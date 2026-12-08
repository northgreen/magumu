//! 显式旧产品目录迁移；原件始终保留，发布前完成锁定、备份和校验。
mod inventory;
use inventory::{Inventory, Locks};
use magumu_run_controller::{Error, Result};
use std::path::{Path, PathBuf};

/// 一个来源目录及其新的、尚未存在的目标目录。
#[derive(Clone, Debug)]
pub struct Entry {
    /// 保留原件的旧目录。
    pub source: PathBuf,
    /// 验证成功后原子发布的目录。
    pub destination: PathBuf,
}

/// 迁移结果；备份目录包含逐字节原件及 SHA-256 清单。
#[derive(Debug)]
pub struct Receipt {
    /// 已发布的目标。
    pub destination: PathBuf,
    /// 保留的完整备份。
    pub backup: PathBuf,
    /// 备份文件数量。
    pub files: usize,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Configuration(format!("迁移：{}", message.into()))
}

/// 预览核验文件清单与边界，不创建目录、锁或备份。
pub fn preview(entry: &Entry) -> Result<usize> {
    check_paths(entry)?;
    Ok(Inventory::scan(&entry.source)?.files.len())
}

fn check_paths(entry: &Entry) -> Result<()> {
    if !entry.source.is_absolute() || !entry.destination.is_absolute() {
        return Err(invalid("来源与目标必须为绝对路径"));
    }
    let source = entry.source.canonicalize()?;
    let parent = entry
        .destination
        .parent()
        .ok_or_else(|| invalid("无目标父目录"))?;
    let parent = parent
        .ancestors()
        .find(|path| path.exists())
        .ok_or_else(|| invalid("无已存在的目标祖先"))?
        .canonicalize()?;
    if parent.starts_with(&source) || entry.destination.starts_with(&source) {
        return Err(invalid("目标不能位于来源内部"));
    }
    match std::fs::symlink_metadata(&entry.destination) {
        Ok(_) => return Err(invalid("目标已存在；请显式检查，迁移不会覆盖")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if std::fs::symlink_metadata(&entry.source)?
        .file_type()
        .is_symlink()
    {
        return Err(invalid("来源目录不能为软链接"));
    }
    Ok(())
}

/// 执行一次目录事务。失败保留原件和已创建的备份；只发布完整目标。
/// 多个目录逐个提交，某目录失败时先前 Receipt 仍有效。
pub fn apply(entry: &Entry) -> Result<Receipt> {
    preview(entry)?;
    let parent = entry.destination.parent().expect("已验证父目录");
    super::files::create_private_directory(parent)?;
    let guard_path = parent.join(".magumu-migration.lock");
    let guard = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(guard_path)?;
    guard.try_lock().map_err(|_| invalid("另一迁移正在执行"))?;
    check_paths(entry)?;
    let initial = Inventory::scan(&entry.source)?;
    let _locks = Locks::acquire(&entry.source, &initial)?;
    // SQLite 获锁可能产生 WAL 文件，因此在锁定后重新冻结完整清单。
    let original = Inventory::scan(&entry.source)?;
    let backup = tempfile::Builder::new()
        .prefix("magumu-backup-")
        .tempdir_in(parent)?
        .keep();
    let backup_data = backup.join("original");
    original.copy(&entry.source, &backup_data)?;
    original.verify(&entry.source, &backup_data)?;
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&original.files)?,
    )?;
    let stage = tempfile::Builder::new()
        .prefix(".magumu-migration-")
        .tempdir_in(parent)?;
    let staged_data = stage.path().join("data");
    original.copy(&backup_data, &staged_data)?;
    original.verify(&entry.source, &staged_data)?;
    migrate_config(&staged_data)?;
    validate(&staged_data)?;
    // 发布前重读原件，拒绝合作式锁之外的并发改写。
    original.verify(&entry.source, &backup_data)?;
    check_paths(entry)?;
    std::fs::rename(&staged_data, &entry.destination)?;
    Ok(Receipt {
        destination: entry.destination.clone(),
        backup,
        files: original.files.len(),
    })
}

fn migrate_config(directory: &Path) -> Result<()> {
    let path = directory.join("config.json");
    if !path.is_file() {
        return Ok(());
    }
    let (text, _) = super::files::read_text(&path, directory)?;
    let mut document = crate::configuration::Config::parse_document(&text)
        .map_err(|_| invalid("配置 JSON 或重复键无效"))?;
    let root = document
        .as_object_mut()
        .ok_or_else(|| invalid("配置须为对象"))?;
    root.remove("version");
    if let Some(providers) =
        root.get_mut("providers").and_then(|v| v.as_array_mut())
    {
        for provider in providers {
            if let Some(provider) = provider.as_object_mut() {
                provider.remove("adapter_version");
            }
        }
    }
    if let Some(schema) = root.get_mut("$schema")
        && let Some(value) = schema.as_str()
        && value.starts_with("urn:next-agents:")
    {
        *schema = value.replacen("urn:next-agents:", "urn:magumu:", 1).into();
    }
    std::fs::write(path, serde_json::to_vec_pretty(&document)?)?;
    Ok(())
}

fn validate(directory: &Path) -> Result<()> {
    let config = directory.join("config.json");
    if config.is_file() {
        let selection = super::ConfigSelection {
            explicit: Some(config),
            environment: None,
            directories: super::UserDirectories {
                config: directory.into(),
                state: directory.into(),
                cache: directory.into(),
            },
            project: directory.into(),
            project_trusted: false,
        };
        super::load_config(&selection)?;
    }
    inventory::validate_history(directory)
}

/// 零业务启动的迁移入口。默认 dry-run，只有 --apply 允许写入。
/// 可用 --project PATH 附加一个旧项目目录；不会修改项目信任授权。
pub fn command(mut arguments: impl Iterator<Item = String>) -> Result<()> {
    let mut execute = false;
    let mut mode_seen = false;
    let mut project = None;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dry-run" | "--apply" if !mode_seen => {
                execute = argument == "--apply";
                mode_seen = true;
            }
            "--project" if project.is_none() => {
                project =
                    Some(PathBuf::from(arguments.next().ok_or_else(usage)?));
            }
            _ => return Err(usage()),
        }
    }
    let directories = super::UserDirectories::discover()?;
    let mut entries = Vec::new();
    for destination in
        [&directories.config, &directories.state, &directories.cache]
    {
        let source = legacy_path(destination);
        if source.is_dir() {
            entries.push(Entry {
                source,
                destination: destination.clone(),
            });
        }
    }
    if let Some(project) = project {
        let project = project.canonicalize()?;
        entries.push(Entry {
            source: project.join(".next-agents"),
            destination: project.join(".magumu"),
        });
    }
    // macOS/Windows 的 state 位于 config 根内部，仅由父目录事务复制一次。
    let all = entries.clone();
    entries.retain(|entry| {
        !all.iter().any(|parent| {
            parent.source != entry.source
                && entry.source.starts_with(&parent.source)
        })
    });
    for entry in entries {
        let count = preview(&entry)?;
        println!(
            "{} → {} · {count} 文件 · {}",
            entry.source.display(),
            entry.destination.display(),
            if execute { "执行" } else { "dry-run" }
        );
        if execute {
            let receipt = apply(&entry)?;
            println!(
                "已验证并发布；原件保留；备份 {}",
                receipt.backup.display()
            );
        }
    }
    Ok(())
}

fn legacy_path(path: &Path) -> PathBuf {
    let components = path.components().collect::<Vec<_>>();
    let product = components.iter().rposition(|part| {
        matches!(part.as_os_str().to_str(), Some("magumu" | ".magumu"))
    });
    components
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            if Some(index) == product && part.as_os_str() == "magumu" {
                std::ffi::OsStr::new("next-agents")
            } else if Some(index) == product && part.as_os_str() == ".magumu" {
                std::ffi::OsStr::new(".next-agents")
            } else {
                part.as_os_str()
            }
        })
        .collect()
}

/// 在默认路径将跳过已有旧数据时阻止启动，要求用户显式迁移。
pub fn require_migration(destination: &Path) -> Result<()> {
    let source = legacy_path(destination);
    if source != destination && source.is_dir() && !destination.exists() {
        return Err(invalid(format!(
            "发现旧数据 {}；请先运行 magumu migrate --dry-run，再显式 --apply",
            source.display()
        )));
    }
    Ok(())
}

fn usage() -> Error {
    invalid("magumu migrate [--dry-run | --apply] [--project PATH]")
}
