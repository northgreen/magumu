//! Pi 1.5.2 的纯数据导入与离线目录 CLI；始终跳过连接和鉴权字段。
mod discovery;
mod import;
pub use discovery::{Discovery, discover};
pub use import::{ImportReport, import_pi};
use next_agent::{Error, Result, model_catalog::ModelCatalog};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// 有界 JSON 读取，绝不解释 JS 或 JSON 中的命令。
pub(super) fn read_json(path: &Path) -> Result<serde_json::Value> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Configuration("Pi 输入须为常规 JSON 文件".into()));
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(Error::Configuration("Pi 输入超过16MiB".into()));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| Error::Configuration("Pi 输入须为UTF-8".into()))?;
    next_agent::Config::parse_document(text)
}
/// 原子替换，失败保持旧目录；幂等导入保持字节和修订一致。
pub fn save(catalog: &ModelCatalog, path: &Path) -> Result<()> {
    catalog.validate()?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, catalog)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)
        .map_err(|e| Error::Io(e.error.to_string()))?;
    Ok(())
}
/// `config models import-pi/list/show` 无需启动 Application 或日志。
pub fn command(mut arguments: impl Iterator<Item = String>) -> Result<()> {
    let action = arguments.next().ok_or_else(usage)?;
    let mut source = None;
    let mut out = None;
    let mut reference = None;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--source" if source.is_none() => {
                source = Some(PathBuf::from(arguments.next().ok_or_else(usage)?));
            }
            "--out" if out.is_none() => {
                out = Some(PathBuf::from(arguments.next().ok_or_else(usage)?));
            }
            _ if action == "show" && reference.is_none() => {
                reference = Some(argument);
            }
            _ => return Err(usage()),
        }
    }
    match action.as_str() {
        "import-pi" => {
            let report = import_pi(&discover(source.as_deref())?)?;
            let path = out.as_deref().ok_or_else(usage)?;
            let previous = if path.exists() {
                Some(ModelCatalog::load(path)?)
            } else {
                None
            };
            let added = report
                .catalog
                .entries
                .iter()
                .filter(|entry| {
                    previous.as_ref().is_none_or(|old| {
                        !old.entries
                            .iter()
                            .any(|e| e.provider == entry.provider && e.model == entry.model)
                    })
                })
                .count();
            let updated = report
                .catalog
                .entries
                .iter()
                .filter(|entry| {
                    previous.as_ref().is_some_and(|old| {
                        old.entries.iter().any(|e| {
                            e.provider == entry.provider && e.model == entry.model && e != *entry
                        })
                    })
                })
                .count();
            save(&report.catalog, path)?;
            println!(
                "新增 {added}，更新 {updated}，总计 {}",
                report.catalog.entries.len()
            );
            for source in report.sources {
                println!("来源：{}", source.display());
            }
            for diagnostic in report.diagnostics {
                println!("提示：{diagnostic}");
            }
            Ok(())
        }
        "list" | "show" if out.is_none() => {
            let catalog = ModelCatalog::load(source.as_deref().ok_or_else(usage)?)?;
            if action == "show" {
                let reference = reference.ok_or_else(usage)?;
                let (provider, model) = next_agent::model_catalog::split_reference(&reference)?;
                let entry = catalog
                    .entries
                    .iter()
                    .find(|entry| entry.provider == provider && entry.model == model)
                    .ok_or_else(|| Error::Unknown(reference.clone()))?;
                println!("{}", serde_json::to_string_pretty(entry)?);
            } else {
                println!("修订：{}；导入器：{}", catalog.revision, catalog.importer);
                for entry in catalog.entries {
                    println!("{}/{} · {}", entry.provider, entry.model, entry.source);
                }
            }
            Ok(())
        }
        _ => Err(usage()),
    }
}
fn usage() -> Error {
    Error::InvalidArguments(
        concat!(
            "config models import-pi [--source PATH] --out FILE | ",
            "config models list --source FILE | ",
            "config models show provider/model --source FILE",
        )
        .into(),
    )
}
