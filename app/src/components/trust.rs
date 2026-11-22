//! 用户显式全产品批准；持久主体是规范清单路径，撤销令牌不依赖重载或重启
use super::*;
use composition_compat::CapabilityGrant;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct TrustStore {
    path: Option<PathBuf>,
    approved: BTreeMap<PathBuf, String>,
    active: BTreeMap<PathBuf, CapabilityGrant>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedTrust {
    version: u32,
    full_product: BTreeMap<PathBuf, String>,
}

impl TrustStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        let approved = match std::fs::read_to_string(&path) {
            Ok(source) => {
                let saved: SavedTrust = serde_json::from_str(&source)?;
                if saved.version != 1 {
                    return Err(Error::Configuration("不支持的可信profile版本".into()));
                }
                saved.full_product
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path: Some(path),
            approved,
            active: BTreeMap::new(),
        })
    }

    pub fn approve(&mut self, path: &Path, name: String) -> Result<()> {
        let path = std::fs::canonicalize(path)?;
        let mut approved = self.approved.clone();
        approved.insert(path, name);
        self.save(&approved)?;
        self.approved = approved;
        Ok(())
    }

    pub fn grant(&mut self, path: Option<&Path>, name: &str) -> Result<Option<CapabilityGrant>> {
        let Some(path) = path else {
            return Ok(None);
        };
        let path = std::fs::canonicalize(path)?;
        if self
            .approved
            .get(&path)
            .is_none_or(|approved| approved != name)
        {
            return Ok(None);
        }
        let grant = self.active.entry(path).or_default().clone();
        grant.check().map_err(bridge)?;
        Ok(Some(grant))
    }

    pub fn revoke(&mut self, name: &str) -> Result<()> {
        let paths = self
            .approved
            .iter()
            .filter(|(_, approved)| *approved == name)
            .map(|(path, _)| path.clone())
            .collect::<BTreeSet<_>>();
        if paths.is_empty() {
            return Err(Error::Unknown(format!("可信主体：{name}")));
        }
        for path in &paths {
            if let Some(grant) = self.active.remove(path) {
                grant.revoke();
            }
            self.approved.remove(path);
        }
        // 即使磁盘失败也不恢复已撤销能力；错误会明确返回给用户
        self.save(&self.approved)
    }

    fn save(&self, approved: &BTreeMap<PathBuf, String>) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let source = serde_json::to_vec_pretty(&SavedTrust {
            version: 1,
            full_product: approved.clone(),
        })?;
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| -> Result<()> {
            use std::io::Write;
            let mut file = options.open(&temporary)?;
            file.write_all(&source)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result
    }
}

impl Manager {
    pub fn set_trust_file(&self, path: PathBuf) -> Result<()> {
        *self.trust.borrow_mut() = TrustStore::open(path)?;
        Ok(())
    }

    pub async fn approve_full_product(&self, path: &Path) -> Result<String> {
        let source = loading::read_text(path, 2 * 1024 * 1024).await?;
        let config = ComponentConfig::parse(&source, path.parent().unwrap_or(Path::new(".")))?;
        self.trust.borrow_mut().approve(path, config.name.clone())?;
        Ok(format!(
            "已明确批准 {} 的full_product权限；可用/component-revoke {}实时撤销",
            config.name, config.name
        ))
    }

    pub fn revoke_full_product(&self, name: &str) -> Result<String> {
        self.trust.borrow_mut().revoke(name)?;
        Ok(format!("已撤销 {name} 的full_product权限；保留已挂载状态"))
    }
}
