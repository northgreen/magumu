//! 用户显式全产品批准；规范路径、独立代次与同步撤销贯穿存活能力
//!
//! 持久批准由 storage 锁内更新，active 只缓存本进程已签发租约
//! 每次调用仍核对磁盘代次；撤权后由 Application 恢复原生权威门面
use super::*;
use composition_compat::CapabilityGrant;
use serde::{Deserialize, Serialize};
#[cfg(test)]
mod process_tests;
mod storage;
use storage::{Approval, SavedTrust};

#[derive(Default)]
/// 本进程活跃租约缓存；持久批准的权威仍是锁内更新的version2文件
pub(super) struct TrustStore {
    path: Option<PathBuf>,
    saved: SavedTrust,
    active: BTreeMap<PathBuf, (u64, CapabilityGrant)>,
}
impl TrustStore {
    /// 打开严格 version2 持久库；缺失文件视为空批准，非法格式直接失败
    pub fn open(path: PathBuf) -> Result<Self> {
        Ok(Self {
            saved: storage::read(&path)?,
            path: Some(path),
            active: BTreeMap::new(),
        })
    }

    /// 绑定规范清单路径与名称；持久写入在进程间锁内重读合并
    #[cfg(test)]
    pub fn approve(&mut self, path: &Path, name: String) -> Result<()> {
        let path = std::fs::canonicalize(path)?;
        self.approve_canonical(path, name)
    }

    /// 写入已经规范化的路径；异步调用方负责在阻塞池外完成解析。
    pub(super) fn approve_canonical(
        &mut self,
        path: PathBuf,
        name: String,
    ) -> Result<()> {
        let update = move |saved: &mut SavedTrust| -> Result<()> {
            if saved
                .full_product
                .get(&path)
                .is_some_and(|approval| approval.name == name)
            {
                return Ok(());
            }
            let generation =
                saved.generation.checked_add(1).ok_or_else(|| {
                    Error::Configuration(
                        "项目信任版本已达上限，请清理旧工作区信任记录后重试"
                            .into(),
                    )
                })?;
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

    /// 仅对匹配路径/名称的批准签发租约；旧代次先撤销，不因重新批准复活
    pub fn grant(
        &mut self,
        path: Option<&Path>,
        name: &str,
    ) -> Result<Option<CapabilityGrant>> {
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
            storage::persistent_grant(
                file.clone(),
                path.clone(),
                name.into(),
                generation,
            )?
        } else {
            CapabilityGrant::default()
        };
        self.active.insert(path, (generation, grant.clone()));
        Ok(Some(grant))
    }

    /// 先撤销本进程活跃租约，再提交持久撤权；未知主体返回 Unknown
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
    /// 读取并替换管理器信任库；路径 I/O 或严格格式错误阻止安装
    pub fn set_trust_file(&self, path: PathBuf) -> Result<()> {
        *self.trust.borrow_mut() = TrustStore::open(path)?;
        Ok(())
    }

    /// 显式批准规范清单路径与主体名称，持久化后返回提示；不会隐式加载组件
    /// 路径、清单或持久化失败返回原错误，不能由项目正文调用来自授信任
    pub async fn approve_full_product(&self, path: &Path) -> Result<String> {
        let path = tokio::fs::canonicalize(path).await?;
        let source = loading::read_text(&path, 2 * 1024 * 1024).await?;
        let config = ComponentConfig::parse(
            &source,
            path.parent().unwrap_or(Path::new(".")),
        )?;
        self.trust
            .borrow_mut()
            .approve_canonical(path, config.name.clone())?;
        Ok(format!(
            "已明确批准 {} 的full_product权限；可用/component revoke {}实时撤销",
            config.name, config.name
        ))
    }

    /// 实时撤销主体及子委托能力，再恢复被替换的原生状态权威门面
    /// 不重建稳定引擎；恢复失败以 PartialEffects 表达已撤权但清理未完成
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
