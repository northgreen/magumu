//! 显式单文件 Config::load 的模型层读取；自动来源发现仍由宿主管理。
use super::{ProviderConfig, read_config_text};
use magumu_run_controller::{Error, InstructionSection, Result};
use std::{collections::BTreeMap, path::Path};

pub(super) fn load(
    providers: &mut [ProviderConfig],
    root: &Path,
) -> Result<BTreeMap<String, InstructionSection>> {
    let root = root.canonicalize()?;
    let mut sections = BTreeMap::new();
    for provider in providers {
        for model in &mut provider.models {
            let Some(file) = &model.prompt_file else {
                continue;
            };
            let canonical = root.join(file).canonicalize()?;
            let section = read_section(&canonical, &root)?;
            model.prompt_file = Some(canonical);
            sections
                .insert(format!("{}/{}", provider.name, model.name), section);
        }
    }
    Ok(sections)
}

fn read_section(path: &Path, root: &Path) -> Result<InstructionSection> {
    if !path.starts_with(root) {
        return Err(Error::Configuration("模型提示词越过配置来源根".into()));
    }
    let text = read_config_text(path)?;
    if text.trim().is_empty() {
        return Err(Error::Configuration("模型提示词为空".into()));
    }
    Ok(InstructionSection {
        source: path
            .to_str()
            .ok_or_else(|| {
                Error::Configuration("模型提示词路径须为UTF-8".into())
            })?
            .to_owned(),
        digest: magumu_run_controller::instructions::text_digest(&text),
        text,
    })
}
