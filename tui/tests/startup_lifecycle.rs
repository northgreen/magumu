//! 真实 PTY 验证完整装配首屏、初始化取消、错误回收及旧入口顺序。
use composition_host::Application;
use magumu_run_controller::{
    DemoModel, Journal, Model, Tools, start_in_application,
};
use magumu_session_api::{Client, Command, Error, Snapshot};
use magumu_tui::{Bindings, components::DesktopSession};
use std::{
    cell::Cell, collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration,
};

/// 每个场景拥有独立终端和 Application，父测试只负责实际 PTY 驱动。
#[test]
fn startup_lifecycle_pty() {
    if !cfg!(unix) {
        return;
    }
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/startup_pty.py"
        ))
        .arg(std::env::current_exe().unwrap())
        .status()
        .unwrap();
    assert!(status.success());
}

/// 子进程入口；环境变量仅由本文件的 PTY 驱动设置。
#[test]
fn startup_child() {
    let Ok(case) = std::env::var("MAGUMU_STARTUP_CASE") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(tokio::task::LocalSet::new().run_until(scenario(case)));
}

struct PendingSetup(Rc<Cell<bool>>);
impl Drop for PendingSetup {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

async fn marker(path: PathBuf) {
    while !path.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn setup(
    ui: DesktopSession,
    directory: PathBuf,
    case: String,
    dropped: Rc<Cell<bool>>,
    completed: Rc<Cell<bool>>,
    client: Client,
) -> magumu_session_api::Result<()> {
    let _pending = PendingSetup(dropped);
    let mut settings = magumu_tui::configuration::ImageSettings {
        protocol: magumu_tui::configuration::ImageProtocol::Disabled,
        cache_bytes: 1024 * 1024,
        preview_pixels: 4096,
        ..Default::default()
    };
    if case == "initialize-failure" {
        settings.preview_pixels = 0;
    }
    ui.configure_images(settings)?;
    std::fs::write(directory.join("setup-started"), "ready").unwrap();
    marker(directory.join("release")).await;
    assert!(!ui.inspect().await?.buffers.is_empty());
    if case == "snapshot-gap" {
        // 临时目录名提供本次专属身份；更新发生在初始快照之后、桥接订阅之前。
        let suffix = directory.file_name().unwrap().to_str().unwrap();
        let name = format!("gap-{}", suffix.rsplit('-').next().unwrap());
        client
            .command(Command::CreateAgent {
                name: name.clone(),
                role: "reviewer".into(),
                model: "demo".into(),
                workspace: directory.clone(),
            })
            .await?;
        std::fs::write(directory.join("expected-agent"), name).unwrap();
    }
    completed.set(true);
    if case == "failure" {
        Err(Error::Configuration("startup fixture failure".into()))
    } else {
        Ok(())
    }
}

async fn scenario(case: String) {
    let directory =
        PathBuf::from(std::env::var_os("MAGUMU_STARTUP_ROOT").unwrap());
    let application = Application::new();
    application.start().await.unwrap();
    application
        .configure_execution(composition_host::ExecutionSettings {
            workers: 1,
            cpu_concurrency: 1,
            ..Default::default()
        })
        .await
        .unwrap();
    let executor = application.executor();
    let models =
        BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
    let magumu_run_controller::StartedSession {
        client,
        runtime: _runtime,
    } = start_in_application(
        application.clone(),
        magumu_run_controller::AgentSettings::demo(),
        models,
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    client
        .command(Command::CreateAgent {
            name: "startup".into(),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: directory.clone(),
        })
        .await
        .unwrap();
    let dropped = Rc::new(Cell::new(false));
    let completed = Rc::new(Cell::new(false));
    let callback = {
        let directory = directory.clone();
        let case = case.clone();
        let dropped = dropped.clone();
        let completed = completed.clone();
        let client = client.clone();
        move |ui| setup(ui, directory, case, dropped, completed, client)
    };
    let run = magumu_tui::run_with_setup(
        client.clone(),
        Bindings::default(),
        callback,
    );
    let result = if case == "cancel" {
        tokio::select! {
            result = run => result,
            _ = marker(directory.join("cancel")) => Err(Error::Interrupted),
        }
    } else {
        run.await
    };
    match case.as_str() {
        "cancel" => {
            assert_eq!(result, Err(Error::Interrupted));
            assert!(dropped.get());
            assert!(!completed.get());
        }
        "failure" => {
            assert_eq!(
                result,
                Err(Error::Configuration("startup fixture failure".into()))
            );
            assert!(dropped.get());
            assert!(completed.get());
            client.snapshot().await.unwrap();
        }
        "initialize-failure" => {
            assert!(matches!(result, Err(Error::Configuration(_))));
            assert!(!completed.get());
            assert!(dropped.get());
            client.snapshot().await.unwrap();
        }
        "legacy" | "snapshot-gap" => {
            result.unwrap();
            assert!(completed.get());
        }
        _ => panic!("未知测试场景"),
    }
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(executor.live_endpoints(), 0);
    println!("STARTUP_CLEAN endpoints=0 case={case}");
}
