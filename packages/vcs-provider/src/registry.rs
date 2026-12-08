//! 仓库元数据内的持久所有权账本；严格拒绝旧开发路径格式。
use super::identity::{FileIdentity, Identity};
use super::*;
use composition_compat::path::PathValue;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    #[serde(with = "super::path_json")]
    path: PathValue,
    state: State,
}

/// 意图从未授予删除权限；预留与实际实例须分别证明。
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum State {
    Intent,
    Reserved(FileIdentity),
    Ready(Identity),
}

pub(super) struct Registry {
    store: PathBuf,
}

/// 主动解锁，避免 fork 尚未 exec 的 fd 副本延长锁期。
pub(super) struct RegistryLock(File);
impl Drop for RegistryLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Registry {
    pub(super) fn store(&self) -> &Path {
        &self.store
    }
    pub(super) fn new(store: PathBuf) -> Self {
        Self { store }
    }
    pub(super) fn lock(&self) -> Result<RegistryLock> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.store.join("magumu-vcs.lock"))
            .map_err(command::io)?;
        file.try_lock()
            .map_err(|error| Failure::Io(error.to_string()))?;
        Ok(RegistryLock(file))
    }
    fn path(&self) -> PathBuf {
        self.store.join("magumu-vcs-workspaces.json")
    }
    fn read(&self) -> Result<Vec<Entry>> {
        let file = match File::open(self.path()) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(vec![]);
            }
            Err(error) => return Err(command::io(error)),
        };
        let mut bytes = vec![];
        file.take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(command::io)?;
        if bytes.len() > 1_048_576 {
            return Err(Failure::InvalidOutput);
        }
        let entries: Vec<Entry> = serde_json::from_slice(&bytes)
            .map_err(|_| Failure::InvalidOutput)?;
        if entries.len() > 4096 {
            return Err(Failure::InvalidOutput);
        }
        for (index, entry) in entries.iter().enumerate() {
            if entry.name.is_empty()
                || entry.name.contains('\0')
                || entries[..index].iter().any(|previous| {
                    previous.path == entry.path || previous.name == entry.name
                })
            {
                return Err(Failure::InvalidOutput);
            }
        }
        Ok(entries)
    }
    pub(super) fn list(&self) -> Result<Vec<Workspace>> {
        Ok(self
            .read()?
            .into_iter()
            .map(|entry| Workspace {
                name: entry.name,
                path: entry.path,
            })
            .collect())
    }
    pub(super) fn insert(&self, workspace: &Workspace) -> Result<()> {
        let mut entries = self.read()?;
        if entries.iter().any(|entry| entry.path == workspace.path) {
            return Err(Failure::DestinationExists);
        }
        entries.push(Entry {
            name: workspace.name.clone(),
            path: workspace.path.clone(),
            state: State::Intent,
        });
        self.save(&entries)
    }
    pub(super) fn remove(&self, workspace: &Workspace) -> Result<()> {
        let mut entries = self.read()?;
        entries.retain(|entry| {
            entry.path != workspace.path || entry.name != workspace.name
        });
        self.save(&entries)
    }
    pub(super) fn bind(
        &self,
        workspace: &Workspace,
        state: State,
    ) -> Result<()> {
        let mut entries = self.read()?;
        let entry = entries
            .iter_mut()
            .find(|entry| {
                entry.path == workspace.path && entry.name == workspace.name
            })
            .ok_or(Failure::NotManaged)?;
        entry.state = state;
        self.save(&entries)
    }
    pub(super) fn state(&self, workspace: &Workspace) -> Result<State> {
        let entry = self
            .read()?
            .into_iter()
            .find(|entry| {
                entry.path == workspace.path && entry.name == workspace.name
            })
            .ok_or(Failure::NotManaged)?;
        Ok(entry.state)
    }
    fn save(&self, entries: &[Entry]) -> Result<()> {
        let bytes =
            serde_json::to_vec(entries).map_err(|_| Failure::InvalidOutput)?;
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
    fn write_snapshot(
        &self,
        file: &mut File,
        path: &Path,
        bytes: &[u8],
    ) -> Result<()> {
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
