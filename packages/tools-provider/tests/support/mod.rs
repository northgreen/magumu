//! 临时目录和本地core应用的中立工具测试装配。
use composition_compat::{
    Data,
    portable::{CallContext, ServiceRef},
};
use composition_host::{Application, Scope};
use magumu_agent::{Control, ExecutionId, InvocationId, Signal};
use magumu_tools_provider::capabilities::{
    Authorization, Capabilities, ExecutorClient, Invocation, Progress,
};
use magumu_tools_provider::resources::Accounting;
use magumu_tools_provider::runtime::{Directory, WorkspaceProvider};
use magumu_tools_provider::{Result, ToolOutput};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

pub struct Environment {
    pub root: tempfile::TempDir,
    pub application: Application,
    pub owner: Scope,
    pub ctx: CallContext,
    pub directory: Directory,
    pub executor: ExecutorClient,
    pub capabilities: Capabilities,
    pub children: Rc<RefCell<Vec<u32>>>,
    pub finished: Rc<RefCell<Vec<u32>>>,
}
impl Environment {
    pub async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let application = Application::new();
        application.start().await.unwrap();
        let owner = application.scope("tools.test", vec![]).await.unwrap();
        let ctx = CallContext::local(
            owner.context(),
            owner.context(),
            application.executor(),
        );
        let directory = Directory::default();
        let executor = ExecutorClient::new(
            ctx.publish(Rc::new(directory.executor())).unwrap(),
            ctx.clone(),
        )
        .unwrap();
        let workspace = WorkspaceProvider::default();
        let authorization =
            Authorization(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
        let progress = Progress(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
        let children = Rc::new(RefCell::new(Vec::new()));
        let finished = Rc::new(RefCell::new(Vec::new()));
        let spawned = children.clone();
        let reaped = finished.clone();
        let accounting = Accounting {
            child: Rc::new(move |_, pid| {
                spawned.borrow_mut().push(pid);
                Box::pin(async { Ok(Ok(())) })
            }),
            finish: Rc::new(move |_, (pid, _)| {
                reaped.borrow_mut().push(pid);
                Box::pin(async { Ok(Ok(())) })
            }),
        };
        let capabilities = Capabilities {
            workspace: ServiceRef::new(
                ctx.publish(Rc::new(workspace.bind(root.path().into())))
                    .unwrap(),
            )
            .unwrap(),
            authorization: ServiceRef::new(
                ctx.publish(Rc::new(authorization)).unwrap(),
            )
            .unwrap(),
            resources: ServiceRef::new(
                ctx.publish(Rc::new(accounting)).unwrap(),
            )
            .unwrap(),
            progress: ServiceRef::new(ctx.publish(Rc::new(progress)).unwrap())
                .unwrap(),
            control: Control {
                signal: ServiceRef::new(
                    ctx.publish(Rc::new(Signal::default())).unwrap(),
                )
                .unwrap(),
            },
        };
        Self {
            root,
            application,
            owner,
            ctx,
            directory,
            executor,
            capabilities,
            children,
            finished,
        }
    }
    pub fn invocation(&self, name: &str, args: Value) -> Invocation {
        let spec = self
            .directory
            .snapshot()
            .into_iter()
            .find(|spec| spec.name == name)
            .expect("已注册的测试工具");
        Invocation {
            execution: ExecutionId("test-execution".into()),
            invocation: InvocationId(format!("test-{name}")),
            name: spec.name,
            generation: spec.generation,
            arguments: Data::from_json(args).unwrap(),
        }
    }
    pub async fn call(&self, name: &str, args: Value) -> Result<Value> {
        let output = self
            .executor
            .execute(self.invocation(name, args), self.capabilities.clone())
            .await
            .unwrap()?;
        Ok(output.value.into_json().unwrap())
    }
    pub fn fresh_control(&self) -> (Rc<Signal>, Control) {
        let signal = Rc::new(Signal::default());
        let control = Control {
            signal: ServiceRef::new(self.ctx.publish(signal.clone()).unwrap())
                .unwrap(),
        };
        (signal, control)
    }
    pub async fn cancelled_call(
        &self,
        name: &str,
        args: Value,
    ) -> (tokio::task::JoinHandle<Result<ToolOutput>>, Rc<Signal>) {
        let (signal, control) = self.fresh_control();
        let mut caps = self.capabilities.clone();
        caps.control = control;
        let executor = self.executor.clone();
        let call = self.invocation(name, args);
        let pending = tokio::task::spawn_local(async move {
            executor.execute(call, caps).await.unwrap()
        });
        (pending, signal)
    }
    pub async fn close(self) {
        self.owner.close().await.unwrap();
        self.application.shutdown().await.unwrap();
    }
}
pub async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(8), future)
        .await
        .expect("tools runtime test deadline")
}
#[cfg(unix)]
pub fn assert_reaped(pid: u32) {
    assert_eq!(
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None),
        Err(nix::errno::Errno::ESRCH),
        "进程{pid}须真实回收"
    );
}
