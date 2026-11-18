use next_agent::*;
mod components;
mod logging;
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let result = tokio::task::LocalSet::new().run_until(run()).await;
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
async fn run() -> Result<()> {
    let mut config_path = None;
    let mut workspace = std::env::current_dir()?;
    let mut journal_path = None;
    let mut memory = false;
    let mut bindings = next_tui::Bindings::default();
    let mut headless = false;
    let mut prompt = "Inspect this workspace".to_string();
    let mut log_directory = None;
    let mut no_log = false;
    let mut log_level = std::env::var("NEXT_AGENTS_LOG").unwrap_or_else(|_| "info".into());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log-dir" => {
                log_directory =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--log-dir path".into())
                    })?))
            }
            "--log-level" => {
                log_level = args
                    .next()
                    .ok_or_else(|| Error::Configuration("--log-level level".into()))?
            }
            "--no-log" => no_log = true,
            "--keys" => {
                bindings = next_tui::Bindings::parse(&std::fs::read_to_string(
                    args.next()
                        .ok_or_else(|| Error::Configuration("--keys path".into()))?,
                )?)?
            }
            "--memory" => memory = true,
            "--config" => {
                config_path =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--config path".into())
                    })?))
            }
            "--workspace" => {
                workspace = PathBuf::from(
                    args.next()
                        .ok_or_else(|| Error::Configuration("--workspace path".into()))?,
                )
            }
            "--journal" => {
                journal_path =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--journal path".into())
                    })?))
            }
            "--headless" => headless = true,
            "--prompt" => {
                prompt = args
                    .next()
                    .ok_or_else(|| Error::Configuration("--prompt text".into()))?
            }
            "--help" | "-h" => {
                println!(
                    "next-agents [--config config.json] [--workspace PATH] [--journal PATH | --memory] [--keys keys.json] [--headless] [--prompt TEXT]\n日志：--log-dir PATH · --log-level off/error/warn/info/debug/trace · --no-log；默认用户状态目录 next-agents/logs，级别 info\nDefault: offline demo model; per-workspace journal in user state directory. TUI: F9 commands, Alt+1 Agents, Alt+2 Tasks, Alt+3 Inbox, Alt+4 Runtime, Ctrl+D exit."
                );
                return Ok(());
            }
            _ => return Err(Error::Configuration(format!("unknown option {arg}"))),
        }
    }
    if memory && journal_path.is_some() {
        return Err(Error::Configuration(
            "--memory and --journal are mutually exclusive".into(),
        ));
    }
    if no_log && log_directory.is_some() {
        return Err(Error::Configuration("--no-log 与 --log-dir 互斥".into()));
    }
    let directory = if no_log {
        None
    } else {
        Some(match log_directory {
            Some(path) => path,
            None => state_directory()?.join("logs"),
        })
    };
    let diagnostics = Rc::new(logging::Logging::init(directory, &log_level)?);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location() {
            tracing::error!(
                event = "panic",
                file = location.file(),
                line = location.line(),
                "发生 panic；不记录可能包含敏感数据的负载"
            );
        }
        previous(info);
    }));
    tracing::info!(
        event = "app_started",
        pid = std::process::id(),
        headless,
        memory,
        diagnostics_enabled = diagnostics.directory.is_some(),
        "应用启动"
    );
    let application = Application::new();
    let result = async {
        application
            .start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        diagnostics.install(&application).await?;
        application
            .start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let config = if let Some(path) = config_path {
            Config::load(&path)?
        } else {
            Config::demo()
        };
        diagnostics.protect_model_credentials(&config)?;
        let mut models: Models =
            BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
        let tools = Tools::in_application(application.clone());
        let manager = components::Manager::install(application.clone(), tools.clone()).await?;
        manager.protect_credentials_with(diagnostics.credential_protector());
        next_agent::components::adapter::install_builtin(&application).await?;
        manager
            .install_many(
                config
                    .components
                    .iter()
                    .filter(|module| matches!(module.target, ComponentTarget::Adapter { .. }))
                    .cloned()
                    .collect(),
            )
            .await?;
        models.extend(
            next_agent::components::providers::install(&application, &config.providers).await?,
        );
        for component in &config.components {
            if let ComponentTarget::Model { alias } = &component.target {
                models
                    .entry(alias.clone())
                    .or_insert_with(|| Rc::new(DemoModel));
            }
        }
        let model = config
            .providers
            .first()
            .and_then(|provider| {
                provider
                    .models
                    .first()
                    .map(|model| provider.model_id(model))
            })
            .or_else(|| {
                config.components.iter().find_map(|component| {
                    if let ComponentTarget::Model { alias } = &component.target {
                        Some(alias.clone())
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_else(|| "demo".into());
        if journal_path.is_none() && !memory {
            let root = workspace_root(&workspace)?;
            let hash = root
                .to_string_lossy()
                .bytes()
                .fold(0xcbf29ce484222325_u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
                });
            journal_path = Some(state_directory()?.join(format!("{hash:016x}.jsonl")));
        }
        let (journal, snapshot) = if let Some(path) = journal_path {
            Journal::open(&path)?
        } else {
            (Journal::memory(), Snapshot::default())
        };
        let _registrations = tools.builtins()?;
        let first_role = config.roles[0].name.clone();
        let manifests = config.components.clone();
        let provider_definitions = config.providers.clone();
        let client = start_in_application(
            application.clone(),
            config,
            models,
            tools,
            journal,
            snapshot,
        )?;
        let mut snapshot = client.snapshot().await?;
        manager.set_client(client.clone(), &provider_definitions);
        manager
            .install_many(
                manifests
                    .iter()
                    .filter(|module| {
                        !module.is_ui() && !matches!(module.target, ComponentTarget::Adapter { .. })
                    })
                    .cloned()
                    .collect(),
            )
            .await?;
        if snapshot.agents.is_empty() {
            client
                .command(Command::CreateAgent {
                    name: "Builder".into(),
                    role: first_role,
                    model,
                    workspace,
                })
                .await?;
            snapshot = client.snapshot().await?;
        }
        if headless {
            let agent = *snapshot.agents.keys().next().unwrap();
            let task = client
                .command(Command::CreateTask {
                    title: prompt,
                    acceptance: "Headless completion".into(),
                    parent: None,
                    dependencies: vec![],
                })
                .await?;
            client
                .command(Command::Assign {
                    task,
                    agent,
                    revision: 0,
                })
                .await?;
            let mut events = client.subscribe();
            tokio::time::timeout(Duration::from_secs(120), async {
                loop {
                    let snapshot = client.snapshot().await?;
                    let state = &snapshot.tasks[&task].state;
                    if matches!(
                        state,
                        TaskState::AwaitingReview
                            | TaskState::Failed
                            | TaskState::Cancelled
                            | TaskState::Interrupted
                    ) {
                        println!("{}", serde_json::to_string_pretty(&snapshot.tasks[&task])?);
                        return if *state == TaskState::AwaitingReview {
                            Ok::<_, Error>(())
                        } else {
                            Err(snapshot.tasks[&task]
                                .error
                                .clone()
                                .unwrap_or(Error::Interrupted))
                        };
                    }
                    if *state == TaskState::AwaitingInput {
                        return Err(Error::PermissionDenied(
                            "headless mode requires explicit interactive authorization; run TUI"
                                .into(),
                        ));
                    }
                    let _ = events.recv().await;
                }
            })
            .await
            .map_err(|_| Error::Model("headless timeout".into()))
            .and_then(|r| r)
        } else {
            next_tui::run_with_setup(client.clone(), bindings, move |ui| async move {
                let parent = ui.owner_context();
                manager.set_ui(parent.clone());
                manager
                    .install_many(
                        manifests
                            .into_iter()
                            .filter(ComponentConfig::is_ui)
                            .collect(),
                    )
                    .await?;
                manager.install_commands(&parent).await
            })
            .await
        }
    }
    .await;
    let cleanup = application
        .shutdown()
        .await
        .map_err(|e| Error::Protocol(e.to_string()));
    let result = result.and(cleanup);
    match &result {
        Ok(()) => tracing::info!(event = "app_stopped", "应用正常退出"),
        Err(error) => tracing::error!(
            event = "app_failed",
            error_kind = error.kind(),
            "应用退出时存在错误；完整业务错误见 Journal 或界面"
        ),
    }
    drop(diagnostics);
    result
}
fn state_directory() -> Result<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .map(|path| path.join("next-agents"))
        .ok_or_else(|| {
            Error::Configuration(
                "缺少用户状态目录；请指定 --journal/--memory 与 --log-dir/--no-log".into(),
            )
        })
}
