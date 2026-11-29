//! 仓库元数据内的持久所有权账本；重启后仍仅回收本服务创建的目录。
use super::*;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    path: PathBuf,
}
pub(super) struct Registry {
    store: PathBuf,
}
impl Registry {
    pub(super) fn store(&self) -> &Path {
        &self.store
    }
    pub(super) fn new(store: PathBuf) -> Self {
        Self { store }
    }
    pub(super) fn lock(&self) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.store.join("magumu-vcs.lock"))
            .map_err(command::io)?;
        file.try_lock()
            .map_err(|error| Failure::Io(error.to_string()))?;
        Ok(file)
    }
    fn path(&self) -> PathBuf {
        self.store.join("magumu-vcs-workspaces.json")
    }
    fn read(&self) -> Result<Vec<Entry>> {
        let file = match File::open(self.path()) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(command::io(error)),
        };
        let mut bytes = vec![];
        file.take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(command::io)?;
        if bytes.len() > 1_048_576 {
            return Err(Failure::InvalidOutput);
        }
        let entries: Vec<Entry> =
            serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidOutput)?;
        if entries.len() > 4096 {
            return Err(Failure::InvalidOutput);
        }
        Ok(entries)
    }
    pub(super) fn list(&self) -> Result<Vec<Workspace>> {
        Ok(self
            .read()?
            .into_iter()
            .map(|entry| Workspace {
                name: entry.name,
                path: entry.path.into(),
            })
            .collect())
    }
    pub(super) fn insert(&self, workspace: &Workspace) -> Result<()> {
        let mut entries = self.read()?;
        let path: PathBuf = workspace
            .path
            .clone()
            .try_into()
            .map_err(|_| Failure::InvalidPath)?;
        if entries.iter().any(|entry| entry.path == path) {
            return Err(Failure::DestinationExists);
        }
        entries.push(Entry {
            name: workspace.name.clone(),
            path,
        });
        self.save(&entries)
    }
    pub(super) fn remove(&self, workspace: &Workspace) -> Result<()> {
        let path: PathBuf = workspace
            .path
            .clone()
            .try_into()
            .map_err(|_| Failure::InvalidPath)?;
        let mut entries = self.read()?;
        entries.retain(|entry| entry.path != path || entry.name != workspace.name);
        self.save(&entries)
    }
    fn save(&self, entries: &[Entry]) -> Result<()> {
        let bytes = serde_json::to_vec(entries).map_err(|_| Failure::InvalidOutput)?;
        if bytes.len() > 1_048_576 || entries.len() > 4096 {
            return Err(Failure::InvalidOutput);
        }
        let path = self
            .store
            .join(format!("magumu-vcs-{}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(command::io)?;
        let result = self.write_snapshot(&mut file, &path, &bytes);
        drop(file);
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }
    fn write_snapshot(&self, file: &mut File, path: &Path, bytes: &[u8]) -> Result<()> {
        file.write_all(bytes).map_err(command::io)?;
        file.sync_all().map_err(command::io)?;
        std::fs::rename(path, self.path()).map_err(command::io)?;
        #[cfg(unix)]
        File::open(&self.store)
            .and_then(|file| file.sync_all())
            .map_err(command::io)?;
        Ok(())
    }
}
