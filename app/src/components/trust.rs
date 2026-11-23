//! 用户显式全产品批准；规范路径、独立代次与同步撤销贯穿存活能力
use super::*;
use composition_compat::CapabilityGrant;
use serde::{Deserialize, Serialize};
#[cfg(test)]
mod process_tests;
mod storage;
use storage::{Approval, SavedTrust};

#[derive(Default)]
pub(super) struct TrustStore {
    path: Option<PathBuf>,
    saved: SavedTrust,
    active: BTreeMap<PathBuf, (u64, CapabilityGrant)>,
}
impl TrustStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            saved: storage::read(&path)?,
            path: Some(path),
            active: BTreeMap::new(),
        })
    }

    pub fn approve(&mut self, path: &Path, name: String) -> Result<()> {
        let path = std::fs::canonicalize(path)?;
        let update = move |saved: &mut SavedTrust| -> Result<()> {
            if saved
                .full_product
                .get(&path)
                .is_some_and(|approval| approval.name == name)
            {
                return Ok(());
            }
            let generation = saved
                .generation
                .checked_add(1)
                .ok_or_else(|| Error::Configuration("信任代次耗尽".into()))?;
            saved
                .full_product
                .insert(path, Approval { name, generation });
            Ok(())
        };
        if let Some(file) = &self.path {
            self.saved = storage::edit(file, update)?;
        } else {
            update(&mut self.saved)?;
            self.saved.generation += 1;
        }
        Ok(())
    }

    pub fn grant(&mut self, path: Option<&Path>, name: &str) -> Result<Option<CapabilityGrant>> {
        let Some(path) = path else {
            return Ok(None);
        };
        if let Some(file) = &self.path {
            self.saved = storage::read(file)?;
        }
        let path = std::fs::canonicalize(path)?;
        let Some(approval) = self
            .saved
            .full_product
            .get(&path)
            .filter(|approval| approval.name == name)
        else {
            return Ok(None);
        };
        let generation = approval.generation;
        if let Some((old_generation, grant)) = self.active.get(&path) {
            if *old_generation == generation {
                grant.check().map_err(bridge)?;
                return Ok(Some(grant.clone()));
            }
            grant.revoke();
        }
        let grant = if let Some(file) = &self.path {
            storage::persistent_grant(file.clone(), path.clone(), name.into(), generation)?
        } else {
            CapabilityGrant::default()
        };
        self.active.insert(path, (generation, grant.clone()));
        Ok(Some(grant))
    }

    pub fn revoke(&mut self, name: &str) -> Result<()> {
        for (path, (_, grant)) in &self.active {
            if self
                .saved
                .full_product
                .get(path)
                .is_some_and(|approval| approval.name == name)
            {
                grant.revoke();
            }
        }
        let update = |saved: &mut SavedTrust| -> Result<()> {
            let before = saved.full_product.len();
            saved
                .full_product
                .retain(|_, approval| approval.name != name);
            if before == saved.full_product.len() {
                return Err(Error::Unknown(format!("可信主体：{name}")));
            }
            Ok(())
        };
        if let Some(file) = &self.path {
            self.saved = storage::edit(file, update)?;
        } else {
            update(&mut self.saved)?;
            self.saved.generation += 1;
        }
        self.active
            .retain(|path, _| self.saved.full_product.contains_key(path));
        Ok(())
    }
}

impl Manager {
    pub fn set_trust_file(&self, path: PathBuf) -> Result<()> {
        *self.trust.borrow_mut() = TrustStore::open(path)?;
        Ok(())
    }

    pub async fn approve_full_product(&self, path: &Path) -> Result<String> {
        let path = std::fs::canonicalize(path)?;
        let source = loading::read_text(&path, 2 * 1024 * 1024).await?;
        let config = ComponentConfig::parse(&source, path.parent().unwrap_or(Path::new(".")))?;
        self.trust
            .borrow_mut()
            .approve(&path, config.name.clone())?;
        Ok(format!(
            "已明确批准 {} 的full_product权限；可用/component-revoke {}实时撤销",
            config.name, config.name
        ))
    }

    pub async fn revoke_full_product(&self, name: &str) -> Result<String> {
        self.trust.borrow_mut().revoke(name)?;
        self.restore_native_authorities(name).await?;
        Ok(format!("已撤销 {name} 的full_product权限；保留已挂载状态"))
    }

    /// 从完整导出反查状态权威，恢复完成后才回收已撤权门面的所有权根
    async fn restore_native_authorities(&self, name: &str) -> Result<()> {
        let recovery = self.records.borrow().get(name).map(|record| {
            let authorities = record
                .prepared
                .config
                .interfaces()
                .into_iter()
                .filter_map(|interface| {
                    interface
                        .strip_prefix("composition.authority_")
                        .and_then(|name| name.strip_suffix("/v1"))
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>();
            (record.id, authorities)
        });
        let Some((root, authorities)) = recovery else {
            return Ok(());
        };
        if authorities.is_empty() {
            return Ok(());
        }
        for authority in authorities {
            self.application
                .recover_authority(&authority)
                .await
                .map_err(|error| {
                    Error::PartialEffects(format!(
                        "权限已撤销，但原生{authority}门面恢复失败：{error}"
                    ))
                })?;
        }
        self.application
            .runtime()
            .request_dispose(root)
            .map_err(|error| bridge(error.into()))
    }
}
