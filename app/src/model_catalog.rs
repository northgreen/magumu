//! Pi 1.5.2 的纯数据导入与离线目录 CLI；始终跳过连接和鉴权字段。
mod discovery;
mod import;
mod jsonc;
pub use discovery::{Discovery, discover};
pub use import::{ImportReport, import_pi};
use magumu_run_controller::{Error, Result, model_catalog::ModelCatalog};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// 有界 JSON 读取，绝不解释 JS 或 JSON 中的命令。
pub(super) fn read_json(path: &Path) -> Result<serde_json::Value> {
    read_json_with_digest(path).map(|(value, _)| value)
}
pub(super) fn read_json_with_digest(
    path: &Path,
) -> Result<(serde_json::Value, String)> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
        return Err(Error::Configuration("Pi 输入须为常规 JSON 文件".into()));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // 预检查与open之间仍可被替换；命名管道不能等待写入者。
        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
        return Err(Error::Configuration(
            "Pi 输入须为有界常规 JSON 文件".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(Error::Configuration("Pi 输入超过16MiB".into()));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Configuration("Pi 输入须为UTF-8".into()))?;
    let value = crate::configuration::Config::parse_document(
        &jsonc::strip_comments(text)?,
    )?;
    use sha2::{Digest, Sha256};
    Ok((value, format!("{:x}", Sha256::digest(&bytes))))
}
/// 原子替换，失败保持旧目录；幂等导入保持字节和修订一致。
pub fn save(catalog: &ModelCatalog, path: &Path) -> Result<()> {
    catalog.validate()?;
    let bytes = serde_json::to_vec_pretty(catalog)?;
    if bytes.len() + 1 > 16 * 1024 * 1024 {
        return Err(Error::Configuration("模型目录超过16MiB".into()));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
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
                source =
                    Some(PathBuf::from(arguments.next().ok_or_else(usage)?));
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
                        !old.entries.iter().any(|e| {
                            e.provider == entry.provider
                                && e.model == entry.model
                        })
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
                            e.provider == entry.provider
                                && e.model == entry.model
                                && e != *entry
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
                println!(
                    "来源：{}",
                    source.display().to_string().escape_debug()
                );
            }
            for diagnostic in report.diagnostics {
                println!("提示：{diagnostic}");
            }
            Ok(())
        }
        "list" | "show" if out.is_none() => {
            let catalog =
                ModelCatalog::load(source.as_deref().ok_or_else(usage)?)?;
            if action == "show" {
                let reference = reference.ok_or_else(usage)?;
                let (provider, model) =
                    magumu_run_controller::model_catalog::split_reference(
                        &reference,
                    )?;
                let entry = catalog
                    .entries
                    .iter()
                    .find(|entry| {
                        entry.provider == provider && entry.model == model
                    })
                    .ok_or_else(|| Error::Unknown(reference.clone()))?;
                println!("{}", serde_json::to_string_pretty(entry)?);
            } else {
                println!(
                    "修订：{}；导入器：{}",
                    catalog.revision, catalog.importer
                );
                for entry in catalog.entries {
                    println!(
                        "{}/{} · {}",
                        entry.provider,
                        entry.model,
                        entry.source.escape_debug()
                    );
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
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };

    #[test]
    fn pi_metadata_fifo_is_rejected_without_waiting_for_a_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("package.json");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: 独占测试目录中的有效C路径，权限仅属当前用户。
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let source = path.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            sender.send(read_json(&source)).unwrap();
        });
        let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            // 回归实现若阻塞，先释放读取线程，保留失败断言并回收fixture。
            let _writer = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path);
        }
        worker.join().unwrap();
        assert!(result.expect("Pi元数据读取不得等待FIFO写入者").is_err());
    }
}
