//! 同源与真实C ABI Reader经core读取、惰性技能、原子重载和退役。
use composition_host::Application;
use magumu::sources::{
    InstructionLoader, InstructionStore, ProjectScope, SourceErrorKind,
    reader::Reader,
    skills::{Settings, SkillCatalog},
};
use magumu_document_formats::{Formats, FormatsInputs};
use proptest::prelude::*;
use std::{fs, path::Path, rc::Rc};

fn header(format: &str, name: &str, desc: &str, disabled: bool) -> String {
    let mut text = String::new();
    for (key, value) in [
        ("name", name),
        ("description", desc),
        (
            "disable-model-invocation",
            if disabled { "true" } else { "false" },
        ),
    ] {
        let line = match format {
            "textile" => format!("p({key}). {value}\n"),
            "rdoc" => format!("{key}:: {value}\n"),
            "creole" => format!("<<{key} {value}>>\n"),
            "wiki" | "mediawiki" => format!("<!-- {key}: {value} -->\n"),
            "pod" => format!("=for {key} {value}\n\n"),
            _ => format!(":{key}: {value}\n"),
        };
        text.push_str(&line);
    }
    if format == "pod" {
        text.push_str("=cut\n");
    }
    text
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    #[test]
    fn same_source_reader_drives_real_sources(
        name in "[a-z][a-z0-9]{2,16}",
        description in "[a-zA-Z]{1,32}",
        body in "[\\p{L}\\p{N} \\n]{1,128}",
        disabled in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let instance = app.install::<Formats>(FormatsInputs {}).await.unwrap();
                let reader = Reader::connect(&app).await.unwrap();
                exercise(&app, reader, &name, &description, &body, disabled).await;
                instance.retire().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            }));
    }
}
async fn exercise(
    app: &Application,
    reader: Reader,
    name: &str,
    desc: &str,
    body: &str,
    disabled: bool,
) {
    let directory = tempfile::tempdir().unwrap();
    let global = directory.path().join("global");
    let project = directory.path().join("project");
    fs::create_dir_all(&global).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    let extensions = [
        "textile",
        "rdoc",
        "creole",
        "wiki",
        "mediawiki",
        "rst",
        "asciidoc",
        "adoc",
        "asc",
        "pod",
    ];
    for (index, format) in extensions.iter().enumerate() {
        let agent_path = global.join(format!("AGENTS.{format}"));
        fs::write(&agent_path, body).unwrap();
        let scope = ProjectScope::discover(&project, &project, true).unwrap();
        let store = InstructionStore::open_async(
            InstructionLoader {
                global: global.clone(),
                project: scope.clone(),
            },
            Some(reader.clone()),
        )
        .await
        .unwrap();
        let snapshot = store.snapshot();
        assert_eq!(snapshot.sections[0].text, body);
        let reloaded = store.reload_async().await.unwrap();
        assert_eq!(reloaded.digest, snapshot.digest);
        assert!(reloaded.generation > snapshot.generation);
        let snapshot = reloaded;
        let skill_name = format!("{name}{index}");
        let path = global.join(format!("skills/{index}/SKILL.{format}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!("\n{body}");
        fs::write(
            &path,
            format!("{}{body}", header(format, &skill_name, desc, disabled)),
        )
        .unwrap();
        let catalog = SkillCatalog::open_async(
            global.clone(),
            scope,
            Settings::default(),
            false,
            Some(reader.clone()),
        )
        .await
        .unwrap();
        let frozen = catalog.snapshot();
        let metadata =
            frozen.skills.iter().find(|s| s.name == skill_name).unwrap();
        assert_eq!(metadata.description, desc);
        assert_eq!(metadata.disable_model_invocation, disabled);
        assert_eq!(Path::new(&metadata.location), path.canonicalize().unwrap());
        assert!(
            catalog
                .expand_async(&skill_name, frozen.generation, "arg")
                .await
                .unwrap()
                .ends_with(&body)
        );
        fs::write(
            &path,
            format!("{}\n", header(format, &skill_name, desc, !disabled)),
        )
        .unwrap();
        assert_eq!(
            catalog
                .expand_async(&skill_name, frozen.generation, "")
                .await
                .unwrap_err()
                .kind,
            SourceErrorKind::SkillChanged
        );
        fs::write(&path, header(format, &skill_name, "", disabled)).unwrap();
        assert_eq!(
            catalog.reload_async().await.unwrap_err().kind,
            SourceErrorKind::InvalidFrontmatter
        );
        assert!(Rc::ptr_eq(&frozen, &catalog.snapshot()));
        fs::remove_file(&path).unwrap();
        // 多格式同名来源显式歧义，整批指令快照保留。
        fs::write(global.join("AGENTS.org"), body.as_bytes()).unwrap();
        assert_eq!(
            store.reload_async().await.unwrap_err().kind,
            SourceErrorKind::AmbiguousFormat
        );
        assert!(Rc::ptr_eq(&snapshot, &store.snapshot()));
        fs::remove_file(global.join("AGENTS.org")).unwrap();
        fs::remove_file(agent_path).unwrap();
    }
    reader.retire().await.unwrap();
    // 即使扩展名目录仍冻结，旧调用须通过core报告关闭。
    fs::write(global.join("AGENTS.rst"), body).unwrap();
    let scope = ProjectScope::discover(&project, &project, true).unwrap();
    let failed = InstructionStore::open_async(
        InstructionLoader {
            global,
            project: scope,
        },
        Some(reader),
    )
    .await;
    assert_eq!(
        failed.err().unwrap().kind,
        SourceErrorKind::ReaderUnavailable
    );
    assert!(app.executor().live_endpoints() < 100);
}

/// 显式预构建动态库，测试内部保持零嵌套Cargo及唯一target。
#[tokio::test(flavor = "current_thread")]
#[ignore = "set MAGUMU_TEST_DOCUMENT_MODULE to the built official cdylib"]
async fn ffi_official_artifact_reads_and_retires() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let fixture = tempfile::tempdir().unwrap();
            let module = std::env::var_os("MAGUMU_TEST_DOCUMENT_MODULE")
                .expect("official Reader artifact");
            let artifact = artifact(fixture.path(), Path::new(&module));
            let app = Application::new();
            app.start().await.unwrap();
            let reader =
                Reader::install_artifact(&app, &artifact).await.unwrap();
            exercise(&app, reader, "ffi", "FFI metadata", "汉字éλ\n", false)
                .await;
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
fn artifact(
    root: &Path,
    source: &Path,
) -> magumu::distribution::ModuleArtifact {
    use sha2::{Digest, Sha256};
    fs::create_dir(root.join("modules")).unwrap();
    let path = root.join("modules/reader.so");
    fs::copy(source, &path).unwrap();
    fs::write(root.join("host"), "explicit trusted test host").unwrap();
    let bytes = fs::read(&path).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().unwrap().permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    let manifest = serde_json::json!({
        "format": 1,
        "files": {
            "modules/reader.so": {
                "sha256": format!("{:x}", Sha256::digest(bytes)),
                "size": path.metadata().unwrap().len(),
                "mode": mode,
            },
        },
        "modules": [{
            "name": "reader",
            "role": "document-reader",
            "path": "modules/reader.so",
            "interface": {
                "namespace": "composition",
                "name": "component_module",
                "major": 1,
            },
        }],
    });
    fs::write(
        root.join("release-manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    magumu::distribution::Installation::from_executable(root.join("host"))
        .unwrap()
        .module("reader")
        .unwrap()
}
