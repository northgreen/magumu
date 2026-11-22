//! 可信主体能力租约；同一祖先令牌贯穿目录、已签发对象与再委托
use crate::{Error, Result};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug)]
pub struct CapabilityGrant {
    live: Arc<AtomicBool>,
    parent: Option<Arc<CapabilityGrant>>,
}

impl Default for CapabilityGrant {
    fn default() -> Self {
        Self {
            live: Arc::new(AtomicBool::new(true)),
            parent: None,
        }
    }
}

impl CapabilityGrant {
    pub fn check(&self) -> Result<()> {
        if !self.live.load(Ordering::Acquire) {
            return Err(Error::CapabilityRevoked);
        }
        if let Some(parent) = &self.parent {
            parent.check()?;
        }
        Ok(())
    }

    /// 撤销不等待Backend或在途业务；已接受副作用仍按core契约完成清理
    pub fn revoke(&self) {
        self.live.store(false, Ordering::Release);
    }

    pub fn delegate(&self) -> Result<Self> {
        self.check()?;
        Ok(Self {
            live: Arc::new(AtomicBool::new(true)),
            parent: Some(Arc::new(self.clone())),
        })
    }
}
