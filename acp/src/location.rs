//! 可信宿主显式提供的模块路径与摘要；这里没有发布目录发现或环境后备。
use magumu_orchestration::{Error, Result};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// 纯拥有型模块定位值；生产输入来自宿主官方发布清单。
#[derive(Clone, Debug)]
pub struct ModuleLocation {
    path: PathBuf,
    sha256: String,
}
impl ModuleLocation {
    /// 在可信宿主边界校验绝对路径和固定SHA-256格式。
    pub fn new(path: PathBuf, sha256: String) -> Result<Self> {
        if !path.is_absolute()
            || sha256.len() != 64
            || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Error::Configuration(
                "ACP模块定位需要绝对路径和SHA-256".into(),
            ));
        }
        Ok(Self { path, sha256 })
    }
    /// 独立开发/测试入口；调用者显式选择文件，生产装配不得使用它。
    pub fn for_development(path: impl AsRef<Path>) -> Result<Self> {
        let path = std::fs::canonicalize(path)?;
        let mut file = std::fs::File::open(&path)?;
        let mut digest = Sha256::new();
        let mut bytes = [0; 65536];
        loop {
            let count = file.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            digest.update(&bytes[..count]);
        }
        Self::new(path, format!("{:x}", digest.finalize()))
    }
    /// 清单绑定的真实文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// 在不可变映像上核对的预期摘要。
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}
