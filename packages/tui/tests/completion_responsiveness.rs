//! 慢候选提供者下，真实生产事件循环持续接收输入、绘制和退出。
use composition_compat::{ExportObject, component_interface};
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::{Command, Error, Snapshot};
use magumu_tui::{Bindings, components::completion};
use std::{cell::Cell, collections::BTreeMap, path::PathBuf, rc::Rc};

#[test]
fn slow_completion_real_event_loop_pty() {
    if !cfg!(unix) {
        return;
    }
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/completion_pty.py"
        ))
        .arg(std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success());
}

struct SlowProvider {
    root: PathBuf,
    calls: Cell<u64>,
    active: Rc<Cell<usize>>,
}
struct Call(Rc<Cell<usize>>);
impl Drop for Call {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
#[component_interface(namespace = "ui", name = "completion", version = 3)]
impl SlowProvider {
    pub async fn filter(
        &self,
        request: completion::Request,
    ) -> composition_compat::Result<
        magumu_session_api::Result<Vec<completion::Choice>>,
    > {
        self.active.set(self.active.get() + 1);
        let _call = Call(self.active.clone());
        self.calls.set(self.calls.get() + 1);
        let call = self.calls.get();
        let started = std::time::Instant::now();
        // 每次真实调用落独立握手，父进程确认调用进行中后再发送输入。
        std::fs::write(self.root.join(format!("call-{call}")), &request.text)
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        // core 接受后的端点调用保持惯性；调用方取消等待后仍真实返回。
        std::fs::write(
            self.root.join(format!("returned-{call}")),
            started.elapsed().as_micros().to_string(),
        )
        .unwrap();
        Ok(Ok(request
            .commands
            .into_iter()
            .filter(|c| c.name.starts_with(&request.text))
            .map(|c| completion::Choice {
                name: c.name,
                generation: c.generation,
            })
            .collect()))
    }
}

#[test]
fn completion_child() {
    let Some(directory) = std::env::var_os("MAGUMU_COMPLETION_ROOT") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(async {
        let root = PathBuf::from(directory);
        let app = Application::new();
        app.start().await.unwrap();
        let magumu_run_controller::StartedSession {
            client,
            runtime: _runtime,
        } = start_in_application(
            app.clone(),
            magumu_run_controller::AgentSettings::demo(),
            BTreeMap::from([(
                "demo".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )
        .unwrap();
        client
            .command(Command::CreateAgent {
                name: "completion".into(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: root.clone(),
            })
            .await
            .unwrap();
        let active = Rc::new(Cell::new(0));
        let setup_app = app.clone();
        let setup_root = root.clone();
        let setup_active = active.clone();
        magumu_tui::run_with_setup(
            client.clone(),
            Bindings::default(),
            move |_| async move {
                let previous = setup_app
                    .provider(completion::INTERFACE)
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?
                    .unwrap();
                setup_app
                    .retire(previous.fiber)
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?;
                let provider = Rc::new(SlowProvider {
                    root: setup_root,
                    calls: Cell::new(0),
                    active: setup_active,
                });
                setup_app
                    .provide(
                        SlowProvider::contract(),
                        move |owner, executor| {
                            let provider = provider.clone();
                            Box::pin(async move {
                                provider.export(&executor, owner)
                            })
                        },
                    )
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?;
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(active.get(), 0, "关闭须排空候选调用租约");
        std::fs::write(root.join("exited"), "drained").unwrap();
        client.shutdown().await.unwrap();
        app.shutdown().await.unwrap();
        assert_eq!(app.executor().live_endpoints(), 0);
        println!("COMPLETION_CLEAN endpoints=0 active=0");
    }));
}
