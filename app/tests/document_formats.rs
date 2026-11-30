//! 生成真实文件验证内置格式的来源、元数据与惰性正文边界。
use magumu::sources::{
    InstructionLoader, InstructionStore, ProjectScope, SourceErrorKind,
    skills::{Settings, SkillCatalog},
};
use proptest::prelude::*;
use sha2::{Digest, Sha256};
use std::{fs, rc::Rc};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn builtin_formats_preserve_text_and_lazy_skills(
        name in "[a-z][a-z0-9]{1,15}",
        desc in "[a-zA-Z]{1,40}",
        body in "[\\p{L}\\p{N} \\n]{1,128}",
        disabled in any::<bool>(),
        extension in prop::sample::select(vec!["md", "markdown", "mdown", "mkdn", "org"]),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let global = temp.path().join("global");
        let project = temp.path().join("project");
        fs::create_dir_all(&global).unwrap();
        fs::create_dir_all(project.join(".git")).unwrap();
        let source = global.join(format!("AGENTS.{extension}"));
        fs::write(&source, &body).unwrap();
        let loader = InstructionLoader {
            global: global.clone(),
            project: ProjectScope::discover(&project, &project, true).unwrap(),
        };
        let store = InstructionStore::open(loader).unwrap();
        let snapshot = store.snapshot();
        prop_assert_eq!(&snapshot.sections[0].text, &body);
        prop_assert_eq!(&snapshot.sections[0].source.digest,
            &format!("{:x}", Sha256::digest(body.as_bytes())));
        let path = global.join(format!("skills/{name}/SKILL.{extension}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let header = if extension == "org" {
            format!("#+NAME: {name}\n#+DESCRIPTION: {desc}\n:PROPERTIES:\n:DISABLE_MODEL_INVOCATION: {disabled}\n:END:\n")
        } else {
            format!("---\nname: {name}\ndescription: {desc}\ndisable-model-invocation: {disabled}\n---\n")
        };
        // 无效正文UTF-8证明发现仅读头；显式展开时才触发编码校验。
        let mut bytes = header.as_bytes().to_vec();
        if extension == "org" { bytes.push(b'\n'); }
        bytes.extend_from_slice(&[0xff]);
        fs::write(&path, bytes).unwrap();
        let scope = ProjectScope::discover(&project, &project, true).unwrap();
        let catalog = SkillCatalog::open(global.clone(), scope, Settings::default()).unwrap();
        let skills = catalog.snapshot();
        prop_assert_eq!(&skills.skills[0].name, &name);
        prop_assert_eq!(&skills.skills[0].description, &desc);
        prop_assert_eq!(skills.skills[0].disable_model_invocation, disabled);
        prop_assert_eq!(catalog.expand(&name, skills.generation, "").unwrap_err().kind,
            SourceErrorKind::InvalidEncoding);
        let body = format!("\n{body}");
        fs::write(&path, format!("{header}{body}")).unwrap();
        prop_assert!(catalog.expand(&name, skills.generation, "").unwrap().ends_with(&body));
        // 歧义拒绝且保留完整旧快照。
        let conflicting = if extension == "org" { "md" } else { "org" };
        fs::write(global.join(format!("AGENTS.{conflicting}")), &body).unwrap();
        prop_assert_eq!(store.reload().unwrap_err().kind, SourceErrorKind::AmbiguousFormat);
        prop_assert!(Rc::ptr_eq(&snapshot, &store.snapshot()));
    }
}
