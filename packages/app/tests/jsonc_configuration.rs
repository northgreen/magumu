//! JSONC 来源和键位的生成行为验收，全部数据在独立临时根内。
use magumu::sources::{
    ConfigSelection, SourceErrorKind, UserDirectories, load_config, load_keymap,
};
use proptest::prelude::*;
use std::{fs, path::Path};

fn selection(root: &Path) -> ConfigSelection {
    ConfigSelection {
        explicit: None,
        environment: None,
        directories: UserDirectories {
            config: root.join("global"),
            state: root.join("state"),
            cache: root.join("cache"),
        },
        project: root.join("project"),
        project_trusted: false,
    }
}
fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn invalid_utf8_reports_original_file_and_byte_position(
        comment in "[a-z中😀]{0,30}", style in 0..3usize,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let choice = selection(temp.path());
        let path = choice.directories.config.join("config.jsonc");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let newline = ["\n", "\r\n", "\r"][style];
        let prefix = format!("//{comment}{newline}");
        let mut bytes = prefix.as_bytes().to_vec();
        bytes.push(0xff);
        fs::write(&path, &bytes).unwrap();
        let error = load_config(&choice).unwrap_err();
        prop_assert_eq!(&error.path, &path);
        let session_error = magumu_session_api::Error::from(error.clone());
        prop_assert_eq!(
            session_error,
            magumu_session_api::Error::Configuration(error.to_string()),
        );
        prop_assert_eq!(error.kind, SourceErrorKind::InvalidEncoding);
        let diagnostic = error.diagnostic.unwrap();
        prop_assert_eq!(diagnostic.position.offset, prefix.len());
        prop_assert_eq!(diagnostic.position.line, 2);
        prop_assert_eq!(diagnostic.position.column, 1);
    }

    #[test]
    fn automatic_discovery_explicit_priority_and_trust(steps in 1usize..1000) {
        let temp = tempfile::tempdir().unwrap();
        let mut choice = selection(temp.path());
        let global = choice.directories.config.join("config.jsonc");
        let plain = choice.directories.config.join("config.json");
        write(&global, &format!("{{/*配置*/\"max_steps\":{steps},\
            \"roles\":[{{\"name\":\"r\",\"tools\":[],\
            \"system_prompt\":\"r\"}}],\"providers\":[],}}"));
        write(&choice.project.join(".magumu/config.jsonc"), "invalid");
        write(&choice.project.join(".magumu/keys.jsonc"), "invalid");
        prop_assert_eq!(load_config(&choice).unwrap().config.max_steps, Some(steps));
        prop_assert!(load_keymap(None, &choice.directories).is_ok());
        write(&plain, "{}");
        let error = load_config(&choice).unwrap_err();
        prop_assert!(error.to_string().contains("ambiguous config.jsonc"));
        choice.explicit = Some(global.clone());
        prop_assert_eq!(load_config(&choice).unwrap().config.max_steps, Some(steps));
        choice.explicit = None;
        fs::remove_file(plain).unwrap();
        choice.project_trusted = true;
        prop_assert_eq!(load_config(&choice).unwrap_err().kind,
            SourceErrorKind::InvalidJson);
    }

    #[test]
    fn lower_layer_errors_keep_original_file_pointer_and_unicode_column(
        steps in 1usize..1000, crlf in any::<bool>(),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let mut choice = selection(temp.path());
        choice.project_trusted = true;
        let global = choice.directories.config.join("config.jsonc");
        let newline = if crlf { "\r\n" } else { "\n" };
        let prefix = format!("{{/*中😀*/{newline}\"max_steps\": ");
        write(&global, &format!("{prefix}\"invalid\",}}"));
        write(&choice.project.join(".magumu/config.jsonc"),
            &format!("{{\"max_steps\":{steps},}}"));
        let error = load_config(&choice).unwrap_err();
        prop_assert_eq!(&error.path, &global);
        let diagnostic = error.diagnostic.unwrap();
        prop_assert_eq!(diagnostic.pointer, "/max_steps");
        prop_assert_eq!(diagnostic.position.offset, prefix.len());
        prop_assert_eq!(diagnostic.position.line, 2);
        prop_assert_eq!(diagnostic.position.column, 14);
    }

    #[test]
    fn duplicate_options_rejected_before_component_discovery(n in any::<u32>()) {
        let temp = tempfile::tempdir().unwrap();
        let choice = selection(temp.path());
        write(&choice.directories.config.join("config.jsonc"), &format!(
            "{{\"providers\":[{{\"options\":{{\"k\":{n},\"k\":null,}},}}],}}"
        ));
        let error = load_config(&choice).unwrap_err();
        prop_assert_eq!(error.kind, SourceErrorKind::InvalidJson);
        prop_assert_eq!(error.diagnostic.unwrap().pointer,
            "/providers/0/options/k");
    }

    #[test]
    fn keymap_default_explicit_missing_ambiguity_and_bad_file(
        comment in "[a-z中]{0,20}", legacy in any::<bool>(),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let choice = selection(temp.path());
        let (selected, alternate) = if legacy {
            ("keys.json", "keys.jsonc")
        } else {
            ("keys.jsonc", "keys.json")
        };
        let keys = choice.directories.config.join(selected);
        let plain = choice.directories.config.join(alternate);
        prop_assert!(load_keymap(None, &choice.directories).is_ok());
        prop_assert!(load_keymap(Some(&keys), &choice.directories).is_err());
        write(&keys, &format!("{{/*{comment}*/}}"));
        prop_assert!(load_keymap(None, &choice.directories).is_ok());
        write(&plain, "{}");
        let error = load_keymap(None, &choice.directories).err().unwrap();
        prop_assert!(error.to_string().contains("ambiguous keys.jsonc"));
        prop_assert!(load_keymap(Some(&keys), &choice.directories).is_ok());
        write(&keys, "{\"global\":null,}");
        let error = load_keymap(Some(&keys), &choice.directories).err().unwrap();
        let rendered = error.to_string();
        prop_assert!(rendered.contains(selected));
        prop_assert!(rendered.contains("/global"));
    }

    #[test]
    fn relative_prompt_path_is_bound_to_jsonc_source(prompt in "[a-z中]{1,30}") {
        let temp = tempfile::tempdir().unwrap();
        let choice = selection(temp.path());
        let path = choice.directories.config.join("config.jsonc");
        write(&choice.directories.config.join("prompt.md"), &prompt);
        write(&path, "{/*配置*/\"roles\":[{\"name\":\"r\",\"tools\":[],\
            \"system_prompt_file\":\"prompt.md\",},],}");
        let loaded = load_config(&choice).unwrap();
        prop_assert_eq!(&loaded.config.roles[0].system_prompt, &prompt);
        prop_assert!(loaded.winners["/roles"].ends_with("config.jsonc"));
    }
}
