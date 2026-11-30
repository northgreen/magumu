//! 真实 PTY 验证延后装配的收键、取消、错误回收和旧入口顺序。
use magumu_agent::{
    Application, Command, Config, DemoModel, Error, Journal, Model, Snapshot, Tools,
    start_in_application,
};
use magumu_tui::{Bindings, components::DesktopSession};
use std::{cell::Cell, collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration};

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

struct PendingSetup {
    dropped: Rc<Cell<bool>>,
}
impl Drop for PendingSetup {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

async fn signal_setup(
    ui: DesktopSession,
    directory: PathBuf,
    case: String,
    dropped: Rc<Cell<bool>>,
    completed: Rc<Cell<bool>>,
) -> magumu_agent::Result<()> {
    let _pending = PendingSetup { dropped };
    std::fs::write(directory.join("setup-started"), "ready").unwrap();
    loop {
        if directory.join("release").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // 释放前仍持有真实 Desktop，取消必须先丢弃本 future 再关根。
    assert!(!ui.inspect().await?.buffers.is_empty());
    completed.set(true);
    if case == "failure" {
        Err(Error::Configuration("startup fixture failure".into()))
    } else {
        Ok(())
    }
}

async fn scenario(case: String) {
    let directory = PathBuf::from(std::env::var_os("MAGUMU_STARTUP_ROOT").unwrap());
    let application = Application::new();
    application.start().await.unwrap();
    let executor = application.executor();
    let models = BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
    let client = start_in_application(
        application.clone(),
        Config::demo(),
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
    let initialized = Rc::new(Cell::new(false));
    let setup = {
        let directory = directory.clone();
        let case = case.clone();
        let dropped = dropped.clone();
        let completed = completed.clone();
        let initialized = initialized.clone();
        move |ui| {
            assert!(initialized.get());
            signal_setup(ui, directory, case, dropped, completed)
        }
    };
    let result = if case == "legacy" {
        initialized.set(true);
        magumu_tui::run_with_setup(client.clone(), Bindings::default(), setup).await
    } else {
        let failing = case == "initialize-failure";
        magumu_tui::run_with_deferred_setup(
            client.clone(),
            Bindings::default(),
            move |ui| {
                if failing {
                    return Err(Error::Configuration("initialize fixture failure".into()));
                }
                let settings = magumu_tui::configuration::ImageSettings {
                    protocol: magumu_tui::configuration::ImageProtocol::Disabled,
                    cache_bytes: 1024 * 1024,
                    preview_pixels: 4096,
                    ..Default::default()
                };
                ui.configure_images(settings)?;
                initialized.set(true);
                Ok(())
            },
            setup,
        )
        .await
    };
    match case.as_str() {
        "cancel" => {
            result.unwrap();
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
            // UI 初始化失败只回收其所属子树，agent 仍能经公开接口回应。
            client.snapshot().await.unwrap();
        }
        "initialize-failure" => {
            assert_eq!(
                result,
                Err(Error::Configuration("initialize fixture failure".into()))
            );
            assert!(!completed.get());
            assert!(!dropped.get());
            client.snapshot().await.unwrap();
        }
        "legacy" => {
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
