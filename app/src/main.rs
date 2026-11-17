use next_agent::*;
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
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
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
                    "next-agents [--config config.json] [--workspace PATH] [--journal PATH | --memory] [--keys keys.json] [--headless] [--prompt TEXT]\nDefault: offline demo model; per-workspace journal in user state directory. TUI: F9 commands, Alt+1 Agents, Alt+2 Tasks, Alt+3 Inbox, Alt+4 Runtime, Ctrl+D exit."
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
    let config = if let Some(path) = config_path {
        Config::load(&path)?
    } else {
        Config::demo()
    };
    let mut models: Models = BTreeMap::from([("demo".into(), Rc::new(DemoModel) as Rc<dyn Model>)]);
    for model in &config.models {
        models.insert(model.name.clone(), Rc::new(HttpModel::new(model)?));
    }
    let model = config
        .models
        .first()
        .map(|m| m.name.clone())
        .unwrap_or_else(|| "demo".into());
    if journal_path.is_none() && !memory {
        let root = workspace_root(&workspace)?;
        let hash = root
            .to_string_lossy()
            .bytes()
            .fold(0xcbf29ce484222325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            });
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .ok_or_else(|| {
                Error::Configuration(
                    "set --journal PATH or --memory when no user state directory exists".into(),
                )
            })?;
        journal_path = Some(state.join("next-agents").join(format!("{hash:016x}.jsonl")));
    }
    let (journal, snapshot) = if let Some(path) = journal_path {
        Journal::open(&path)?
    } else {
        (Journal::memory(), Snapshot::default())
    };
    let tools = Tools::default();
    let _registrations = tools.builtins()?;
    let first_role = config.roles[0].name.clone();
    let client = start(config, models, tools, journal, snapshot)?;
    let mut snapshot = client.snapshot().await?;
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
        let result = tokio::time::timeout(Duration::from_secs(120), async {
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
                        "headless mode requires explicit interactive authorization; run TUI".into(),
                    ));
                }
                let _ = events.recv().await;
            }
        })
        .await
        .map_err(|_| Error::Model("headless timeout".into()))
        .and_then(|r| r);
        client.shutdown().await?;
        result
    } else {
        let result = next_tui::run_with_bindings(client.clone(), bindings).await;
        if result.is_err() {
            let _ = client.shutdown().await;
        }
        result
    }
}
