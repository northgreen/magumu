//! 私有原子凭据文件和跨实例刷新锁；错误从未包含token或路径正文。
use rmcp::transport::auth::{
    AuthError, CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

/// 一个服务器身份和端点域对应一个独立文件，禁止原始URL进入文件名。
#[derive(Clone)]
pub struct FileStore {
    root: PathBuf,
    name: String,
}
fn failure() -> AuthError {
    AuthError::CredentialStoreError("私有MCP凭据存储失败".into())
}
impl FileStore {
    /// root必须是专用0700目录；已有宽权限或符号链接会被拒绝。
    pub fn new(root: PathBuf, domain: &str) -> Result<Self, AuthError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root)
                .map_err(|_| failure())?;
            let metadata =
                std::fs::symlink_metadata(&root).map_err(|_| failure())?;
            if !metadata.is_dir()
                || metadata.file_type().is_symlink()
                || metadata.permissions().mode() & 0o077 != 0
            {
                return Err(failure());
            }
        }
        #[cfg(not(unix))]
        {
            return Err(failure());
        }
        Ok(Self {
            root,
            name: format!("{:x}", Sha256::digest(domain.as_bytes())),
        })
    }
    fn path(&self) -> PathBuf {
        self.root.join(format!("{}.json", self.name))
    }
    /// 登出和授权码写入也使用同一个刷新锁，防止迟到刷新恢复已登出的凭据。
    pub async fn exclusive(&self) -> Result<CredentialRefreshGuard, AuthError> {
        let path = self.root.join(format!("{}.lock", self.name));
        let file = open(&path, true, true)?;
        for _ in 0..500 {
            match file.try_lock() {
                Ok(()) => return Ok(CredentialRefreshGuard::new(file)),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => return Err(failure()),
            }
        }
        Err(failure())
    }
    fn load_file(&self) -> Result<Option<StoredCredentials>, AuthError> {
        if !self.path().try_exists().map_err(|_| failure())? {
            return Ok(None);
        }
        let mut file = open(&self.path(), false, false)?;
        let metadata = file.metadata().map_err(|_| failure())?;
        private_file(&metadata)?;
        if metadata.len() > 1024 * 1024 {
            return Err(failure());
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| failure())?;
        if bytes.len() > 1024 * 1024 {
            return Err(failure());
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| failure())
    }
    fn save_file(
        &self,
        credentials: StoredCredentials,
    ) -> Result<(), AuthError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temp = self.root.join(format!(
            ".{}-{}-{}.tmp",
            self.name,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let bytes = serde_json::to_vec(&credentials).map_err(|_| failure())?;
        let result = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut file = options.open(&temp).map_err(|_| failure())?;
            file.write_all(&bytes).map_err(|_| failure())?;
            file.sync_all().map_err(|_| failure())?;
            std::fs::rename(&temp, self.path()).map_err(|_| failure())?;
            File::open(&self.root)
                .and_then(|directory| directory.sync_all())
                .map_err(|_| failure())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    }
}
fn open(path: &Path, write: bool, create: bool) -> Result<File, AuthError> {
    let mut options = OpenOptions::new();
    options.read(true).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| failure())?;
    private_file(&file.metadata().map_err(|_| failure())?)?;
    Ok(file)
}
fn private_file(metadata: &std::fs::Metadata) -> Result<(), AuthError> {
    if !metadata.is_file() {
        return Err(failure());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(failure());
        }
    }
    Ok(())
}
#[async_trait::async_trait]
impl CredentialStore for FileStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        self.load_file()
    }
    async fn save(
        &self,
        credentials: StoredCredentials,
    ) -> Result<(), AuthError> {
        self.save_file(credentials)
    }
    async fn clear(&self) -> Result<(), AuthError> {
        match tokio::fs::remove_file(self.path()).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(())
            }
            Err(_) => Err(failure()),
        }
    }
    async fn acquire_refresh_guard(
        &self,
    ) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        self.exclusive().await.map(Some)
    }
}
