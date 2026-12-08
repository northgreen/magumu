//! 模型专属层来源；Provider 只用于找到显式配置，自动文件名仅取远端 ID。
use super::{files::read_text, *};
use magumu_run_controller::{
    InstructionSection, instructions::InstructionSource,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
mod frozen;
pub(super) use frozen::FrozenModelPrompts;

#[derive(Clone, Debug)]
/// 宿主批准的自动目录与显式覆盖来源，正文不携带文件访问权。
pub struct ModelPrompts {
    global: PathBuf,
    project: ProjectScope,
    explicit: BTreeMap<String, (PathBuf, PathBuf)>,
    targets: Vec<ModelTarget>,
}

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "app.model_prompt_target", version = 1)]
/// 宿主冻结的实际请求目标；别名解析显式覆盖，远端身份选择自动模板。
pub struct ModelTarget {
    /// Provider与模型的本地完整别名。
    pub alias: String,
    /// 本次实际远端模型身份。
    pub model: String,
}

/// 一次模型层选择，来源清单含被遮蔽、缺失与未信任候选。
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "app.model_prompt_selection", version = 1)]
pub struct Selection {
    /// 整层替换；未知模型可以为空。
    pub section: Option<InstructionSection>,
    /// 可直接用于只读检视及 RequestRecord 的元数据。
    pub sources: Vec<InstructionSource>,
}

impl ModelPrompts {
    /// 显式 prompt_file 的批准根由声明配置文件确定，禁止借用项目信任扩大边界。
    pub fn new(
        global: PathBuf,
        project: ProjectScope,
        config: &ConfigSnapshot,
    ) -> SourceResult<Self> {
        let mut explicit = BTreeMap::new();
        let mut targets = Vec::new();
        let source = config.winners.get("/providers").and_then(|path| {
            config.sources.iter().find(|source| &source.path == path)
        });
        for provider in &config.config.providers {
            for model in &provider.models {
                targets.push(ModelTarget {
                    alias: provider.model_id(model),
                    model: model.model.clone(),
                });
                if let Some(file) = &model.prompt_file {
                    let root = source
                        .map(|source| source.trusted_root.clone())
                        .unwrap_or_else(|| project.root.clone());
                    // 启动时就验证显式文件，错误不能拖至首次付费请求。
                    let _ = read_section(file, &root)?;
                    explicit
                        .insert(provider.model_id(model), (file.clone(), root));
                }
            }
        }
        Ok(Self {
            global,
            project,
            explicit,
            targets,
        })
    }

    /// 顺序为显式覆盖→可信项目→全局→内置；选择只使用真实 model ID。
    pub fn select(
        &self,
        workspace: &Path,
        alias: &str,
        model: &str,
    ) -> SourceResult<Selection> {
        let mut sources = Vec::new();
        if let Some((path, root)) = self.explicit.get(alias) {
            let (section, source) = read_section(path, root)?;
            sources.push(source);
            return Ok(Selection {
                section: Some(section),
                sources,
            });
        }
        let filename =
            magumu_run_controller::runtime_prompt::model_filename(model);
        let scope = ProjectScope::discover(workspace, workspace, false)?;
        let project_path =
            scope.root.join(".magumu/model-prompts").join(&filename);
        let global_path = self.global.join("model-prompts").join(&filename);
        let trusted = self.project.trusted && scope.root == self.project.root;
        let mut selected = None;
        for (path, root, allowed) in [
            (&project_path, &scope.root, trusted),
            (&global_path, &self.global, true),
        ] {
            let mut source =
                candidate(path, if allowed { "missing" } else { "untrusted" });
            if allowed {
                match read_section(path, root) {
                    Ok((section, loaded)) => {
                        source = loaded;
                        if selected.is_none() {
                            selected = Some(section);
                        } else {
                            source.status = "shadowed".into();
                        }
                    }
                    Err(error) if error.kind == SourceErrorKind::Missing => {}
                    Err(error) => return Err(error),
                }
            }
            sources.push(source);
        }
        if let Some(section) =
            magumu_run_controller::runtime_prompt::model_section(model)
        {
            let mut source = candidate(Path::new(&section.source), "builtin");
            source.digest = section.digest.clone();
            source.bytes = section.text.len() as u64;
            if selected.is_some() {
                source.status = "shadowed".into();
            } else {
                selected = Some(section);
            }
            sources.push(source);
        }
        Ok(Selection {
            section: selected,
            sources,
        })
    }
}

fn candidate(path: &Path, status: &str) -> InstructionSource {
    InstructionSource {
        path: path.display().to_string(),
        canonical_path: None,
        scope: "model".into(),
        status: status.into(),
        digest: String::new(),
        bytes: 0,
    }
}

fn read_section(
    path: &Path,
    root: &Path,
) -> SourceResult<(InstructionSection, InstructionSource)> {
    let (text, canonical) = read_text(path, root)?;
    if text.trim().is_empty() {
        return Err(SourceError::new(SourceErrorKind::InvalidConfig, path));
    }
    let mut source = candidate(path, "loaded");
    source.canonical_path = Some(canonical.display().to_string());
    source.digest = super::configuration::digest(text.as_bytes());
    source.bytes = text.len() as u64;
    let section = InstructionSection {
        source: source.path.clone(),
        digest: source.digest.clone(),
        text,
    };
    Ok((section, source))
}

#[cfg(test)]
mod publication_tests {
    use super::*;

    #[tokio::test]
    async fn empty_explicit_model_aborts_reload_and_success_freezes_before_next_request()
     {
        let root = tempfile::tempdir().unwrap();
        let global = root.path().join("global");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let file = global.join("explicit.md");
        let source = global.join("AGENTS.md");
        std::fs::write(&file, "initial model").unwrap();
        std::fs::write(&source, "initial source").unwrap();
        let project =
            ProjectScope::discover(&workspace, &workspace, true).unwrap();
        let catalog = ModelPrompts {
            targets: vec![ModelTarget {
                alias: "p/test".into(),
                model: "test".into(),
            }],
            global: global.clone(),
            project: project.clone(),
            explicit: BTreeMap::from([(
                "p/test".into(),
                (file.clone(), global.clone()),
            )]),
        };
        let store =
            InstructionStore::open(InstructionLoader { global, project })
                .unwrap()
                .with_model_prompts(catalog);
        let target = ModelTarget {
            alias: "p/test".into(),
            model: "test".into(),
        };
        store
            .prompt_snapshot_for_async(
                &workspace,
                &workspace,
                None,
                Some(&target),
            )
            .await
            .unwrap();
        let mut role = crate::configuration::Config::demo().roles[0].clone();
        role.system_prompt = "initial role".into();
        store
            .reload_with_role_snapshot(Some(BTreeMap::from([(
                role.name.clone(),
                role.clone(),
            )])))
            .await
            .unwrap();
        let before = store
            .prompt_snapshot_for_async(
                &workspace,
                &workspace,
                Some(&role.name),
                Some(&target),
            )
            .await
            .unwrap();

        std::fs::write(&source, "replacement source").unwrap();
        std::fs::write(&file, " \n\t").unwrap();
        role.system_prompt = "replacement role".into();
        let roles = BTreeMap::from([(role.name.clone(), role.clone())]);
        assert!(
            store
                .reload_with_role_snapshot(Some(roles.clone()))
                .await
                .is_err()
        );
        let after = store
            .prompt_snapshot_for_async(
                &workspace,
                &workspace,
                Some(&role.name),
                Some(&target),
            )
            .await
            .unwrap();
        assert!(std::rc::Rc::ptr_eq(
            &before.instructions,
            &after.instructions
        ));
        assert_eq!(before.role, after.role);
        assert_eq!(before.model, after.model);

        std::fs::write(&file, "replacement model").unwrap();
        std::fs::write(&source, "initial source").unwrap();
        let successful = store
            .reload_with_role_snapshot(Some(roles.clone()))
            .await
            .unwrap();
        assert_eq!(successful.digest, before.instructions.digest);
        assert_eq!(successful.generation, before.instructions.generation + 1);
        // No intervening request: reload itself must have frozen the model.
        std::fs::write(&file, "unpublished model").unwrap();
        std::fs::write(&source, [0xff]).unwrap();
        assert!(store.reload_with_role_snapshot(Some(roles)).await.is_err());
        let final_batch = store
            .prompt_snapshot_for_async(
                &workspace,
                &workspace,
                Some(&role.name),
                Some(&target),
            )
            .await
            .unwrap();
        assert!(std::rc::Rc::ptr_eq(&successful, &final_batch.instructions));
        assert!(
            final_batch.role.unwrap()[0]
                .text
                .contains("replacement role")
        );
        assert_eq!(
            final_batch.model.unwrap().section.unwrap().text,
            "replacement model"
        );
        assert_eq!(
            before.model.unwrap().section.unwrap().text,
            "initial model"
        );
        assert!(before.role.unwrap()[0].text.contains("initial role"));
    }
}
