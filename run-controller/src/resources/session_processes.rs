//! 独立受管接口：共享服务器进程归应用会话，Run只拥有观测关联。
pub(super) use super::session_sampling::sample;
use super::{ledger::Ledger, process};
use composition_compat::{ComponentValue, component_interface};
use std::{cell::RefCell, rc::Rc};

pub(crate) const INTERFACE: &str = "agent.session_processes/v1";
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.session_process_status", version = 1)]
pub(crate) struct SessionStatus {
    pub pids: Vec<u64>,
    pub births: Vec<u64>,
    pub completed: u64,
    pub cpu_ms: Option<u64>,
    pub associated_runs: Vec<u64>,
}
#[derive(composition_host::Component)]
pub(crate) struct SessionProcesses {
    #[input]
    pub(super) state: Rc<RefCell<Ledger>>,
}
#[component_interface(
    namespace = "agent",
    name = "session_processes",
    version = 1
)]
impl SessionProcesses {
    pub async fn child(
        &self,
        owner: String,
        pid: u32,
    ) -> composition_compat::Result<u64> {
        let root = tokio::task::spawn_blocking(move || process::root(pid))
            .await
            .map_err(|_| composition_compat::Error::Closed)?;
        #[cfg(not(target_os = "linux"))]
        let root = root.or(Some(process::ProcessRoot { pid, start: 0 }));
        let root = root.ok_or_else(|| {
            composition_compat::Error::Script(
                "共享服务器缺少可验证的PID出生身份".into(),
            )
        })?;
        let birth = root.start;
        if self.state.borrow().session_cancel.is_cancelled() {
            return Err(composition_compat::Error::Closed);
        }
        self.state.borrow_mut().sessions.child(&owner, root);
        Ok(birth)
    }
    pub async fn finish(
        &self,
        owner: String,
        pid: u32,
        birth: u64,
        cpu: Option<u64>,
    ) -> composition_compat::Result<()> {
        self.state
            .borrow_mut()
            .sessions
            .finish(&owner, pid, birth, cpu);
        sample(self.state.clone()).await
    }
    pub async fn associate(
        &self,
        owner: String,
        run: crate::Id,
    ) -> composition_compat::Result<()> {
        super::session_sampling::boundary(self.state.clone(), |ledger| {
            // 独立工具测试没有Run claim；生产关联只接受真实活动claim。
            if let Some(claim) = ledger.claims.get(&run) {
                if claim.released {
                    return Err(composition_compat::Error::Script(
                        "已释放Run无法关联共享服务器".into(),
                    ));
                }
                ledger.sessions.associate(&owner, run);
            }
            Ok(())
        })
        .await
    }
    pub async fn status(
        &self,
        owner: String,
    ) -> composition_compat::Result<SessionStatus> {
        let ledger = self.state.borrow();
        let session = ledger.sessions.0.get(&owner);
        Ok(SessionStatus {
            pids: session
                .map(|session| {
                    session
                        .children
                        .iter()
                        .map(|root| u64::from(root.pid))
                        .collect()
                })
                .unwrap_or_default(),
            births: session
                .map(|session| {
                    session.children.iter().map(|root| root.start).collect()
                })
                .unwrap_or_default(),
            completed: session
                .map(|session| session.completed.len() as u64)
                .unwrap_or(0),
            cpu_ms: session.and_then(|session| session.total()),
            associated_runs: session
                .map(|session| session.links.keys().copied().collect())
                .unwrap_or_default(),
        })
    }
}
