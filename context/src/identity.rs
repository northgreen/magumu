//! 来源域分配与路径摘要算法。
use magumu_session_api::ProjectIdentity;
use std::path::Path;

/// 原文来源域的宿主初始化算法。
pub trait ProjectIdentityExt {
    /// 为新会话分配持久域，保留进程、时间和单调序列隔离。
    fn session_workspace(root: &Path) -> Self;
    /// 计算稳定工作区域；路径授权由宿主处理。
    fn workspace(root: &Path) -> Self;
}
impl ProjectIdentityExt for ProjectIdentity {
    fn session_workspace(root: &Path) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            id: format!(
                "{}:{}:{nanos}:{}",
                Self::workspace(root).id,
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ),
        }
    }
    fn workspace(root: &Path) -> Self {
        let digest = root
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            });
        Self {
            id: format!("workspace:{digest:016x}"),
        }
    }
}
