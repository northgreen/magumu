//! 有界元数据清单、合作式写锁及逐字节复制校验。
use super::{Result, invalid};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub(super) struct Inventory {
    pub files: BTreeMap<PathBuf, String>,
    directories: Vec<PathBuf>,
}
impl Inventory {
    pub fn scan(root: &Path) -> Result<Self> {
        let mut inventory = Self {
            files: BTreeMap::new(),
            directories: vec![PathBuf::new()],
        };
        let mut index = 0;
        while index < inventory.directories.len() {
            let directory = inventory.directories[index].clone();
            index += 1;
            for entry in std::fs::read_dir(root.join(directory))? {
                let entry = entry?;
                let path = entry.path();
                let kind = entry.file_type()?;
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| invalid("清单越界"))?
                    .to_path_buf();
                if kind.is_dir() {
                    inventory.directories.push(relative);
                } else if kind.is_file() {
                    inventory.files.insert(relative, hash(&path)?);
                } else {
                    return Err(invalid(format!(
                        "只迁移常规目录与文件；请先显式处理 {}",
                        path.display()
                    )));
                }
                if inventory.files.len() + inventory.directories.len() > 100_000
                {
                    return Err(invalid("目录清单超过100000项"));
                }
            }
        }
        inventory.directories.sort();
        Ok(inventory)
    }

    pub fn copy(&self, root: &Path, destination: &Path) -> Result<()> {
        for directory in &self.directories {
            super::super::files::create_private_directory(
                &destination.join(directory),
            )?;
        }
        for relative in self.files.keys() {
            let target = destination.join(relative);
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut target = options.open(target)?;
            let mut source = File::open(root.join(relative))?;
            std::io::copy(&mut source, &mut target)?;
            target.set_permissions(source.metadata()?.permissions())?;
            target.sync_all()?;
        }
        Ok(())
    }

    pub fn verify(&self, source: &Path, copy: &Path) -> Result<()> {
        let current = Self::scan(source)?;
        let copied = Self::scan(copy)?;
        if current.files != self.files
            || copied.files != self.files
            || current.directories != self.directories
            || copied.directories != self.directories
        {
            return Err(invalid("来源发生变化或备份校验失败；原件与备份保留"));
        }
        Ok(())
    }
}

fn hash(path: &Path) -> Result<String> {
    let mut reader = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// Journal旁路锁、诊断锁和SQLite写事务的生命周期覆盖整个复制与发布。
pub(super) struct Locks {
    _files: Vec<File>,
    _databases: Vec<rusqlite::Connection>,
}
impl Locks {
    pub fn acquire(root: &Path, inventory: &Inventory) -> Result<Self> {
        let mut locks = Self {
            _files: vec![],
            _databases: vec![],
        };
        for relative in inventory.files.keys() {
            let path = root.join(relative);
            if path.extension().is_some_and(|v| v == "lock") {
                let file =
                    OpenOptions::new().read(true).write(true).open(&path)?;
                file.try_lock().map_err(|_| {
                    invalid(format!("文件正在使用：{}", path.display()))
                })?;
                locks._files.push(file);
            }
            if path.extension().is_some_and(|v| v == "sqlite3") {
                let db = rusqlite::Connection::open_with_flags(
                    &path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                )
                .map_err(|_| invalid("知识库打开失败"))?;
                db.busy_timeout(std::time::Duration::ZERO)
                    .map_err(|_| invalid("知识库锁设置失败"))?;
                db.execute_batch("BEGIN IMMEDIATE")
                    .map_err(|_| invalid("知识库写入中；请关闭旧应用后重试"))?;
                locks._databases.push(db);
            }
        }
        Ok(locks)
    }
}

pub(super) fn validate_history(root: &Path) -> Result<()> {
    let inventory = Inventory::scan(root)?;
    for relative in inventory.files.keys() {
        let path = root.join(relative);
        if path.extension().is_some_and(|v| v == "sqlite3") {
            let db = rusqlite::Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .map_err(|_| invalid("备份知识库打开失败"))?;
            let status: String = db
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(|_| invalid("备份知识库校验失败"))?;
            if status != "ok" {
                return Err(invalid("备份知识库完整性失败"));
            }
        }
        // 默认业务Journal位于state根。诊断子目录JSONL并非Snapshot。
        let journal_root = relative.components().count() == 1
            || relative.parent() == Some(Path::new("state"));
        if journal_root && path.extension().is_some_and(|v| v == "jsonl") {
            let mut reader = BufReader::new(File::open(path)?);
            let mut line = Vec::new();
            loop {
                line.clear();
                if reader.read_until(b'\n', &mut line)? == 0 {
                    break;
                }
                if line.last() != Some(&b'\n') {
                    break;
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                serde_json::from_slice::<magumu_run_controller::Snapshot>(
                    &line,
                )
                .map_err(|_| invalid("业务Journal完整行损坏；原件保留"))?;
            }
        }
    }
    Ok(())
}
