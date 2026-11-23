//! 可信主体能力租约；同一祖先令牌贯穿目录、已签发对象与再委托
use crate::{Error, Result};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// 可撤销、可再委托的能力令牌；克隆共享失效状态，重新批准不复活旧令牌
#[derive(Clone)]
pub struct CapabilityGrant {
    live: Arc<AtomicBool>,
    parent: Option<Arc<CapabilityGrant>>,
    external: Option<Arc<dyn Fn() -> Result<()> + Send + Sync>>,
}

impl std::fmt::Debug for CapabilityGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapabilityGrant")
            .field("live", &self.live.load(Ordering::Acquire))
            .field("external", &self.external.is_some())
            .finish()
    }
}

impl Default for CapabilityGrant {
    fn default() -> Self {
        Self {
            live: Arc::new(AtomicBool::new(true)),
            parent: None,
            external: None,
        }
    }
}

impl CapabilityGrant {
    /// 同步检查持久授权，失败即永久关闭该令牌
    pub fn checked<F>(check: F) -> Result<Self>
    where
        F: Fn() -> Result<()> + Send + Sync + 'static,
    {
        let grant = Self {
            external: Some(Arc::new(check)),
            ..Self::default()
        };
        grant.check()?;
        Ok(grant)
    }
    /// 同步检查本令牌、全部祖先及外部授权源；失败永久关闭当前令牌
    pub fn check(&self) -> Result<()> {
        if !self.live.load(Ordering::Acquire) {
            return Err(Error::CapabilityRevoked);
        }
        if let Some(parent) = &self.parent {
            parent.check()?;
        }
        if let Some(check) = &self.external
            && let Err(error) = check()
        {
            self.revoke();
            return Err(error);
        }
        Ok(())
    }

    /// 撤销不等待Backend或在途业务；已接受副作用仍按core契约完成清理
    pub fn revoke(&self) {
        self.live.store(false, Ordering::Release);
    }

    /// 仅从当前有效令牌创建子委托；子令牌撤销不影响父，祖先撤销影响全部子孙
    pub fn delegate(&self) -> Result<Self> {
        self.check()?;
        Ok(Self {
            live: Arc::new(AtomicBool::new(true)),
            parent: Some(Arc::new(self.clone())),
            external: None,
        })
    }
}
