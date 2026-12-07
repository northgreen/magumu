//! 显式运行的真实 HTTP 工具续接探针，预热与正式样本分列。
//! 分别记录 Provider 完成 flush 到下一连接 accept、完整正文解析完成。
//! 该边界覆盖工具、调度、持久化及请求续接，归因需后续阶段事件。
#[path = "tool_latency_probe/archive.rs"]
mod archive;
#[path = "tool_latency_probe/history.rs"]
mod history;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
#[path = "tool_latency_probe/wire.rs"]
mod wire;

use magumu_run_controller::*;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wire::{ProbeResult, Sample};

/// 环境只在入口读取；计时开关由启动测试进程的 shell 传入。
struct Settings {
    warmup: usize,
    measured: usize,
    output: PathBuf,
    perf: Option<String>,
    history: String,
    archive_bytes: usize,
}

fn count(name: &str, default: usize, min: usize) -> ProbeResult<usize> {
    let raw = match std::env::var(name) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(default),
        Err(error) => return Err(format!("config.{name}: {error}")),
    };
    let value = raw
        .parse::<usize>()
        .map_err(|e| format!("config.{name}: {e}"))?;
    if !(min..=30).contains(&value) {
        return Err(format!("config.{name}: expected {min}..=30"));
    }
    Ok(value)
}

fn settings() -> ProbeResult<Settings> {
    let parent = PathBuf::from(
        std::env::var_os("MAGUMU_PROBE_OUTPUT_DIR")
            .ok_or("config.output: set MAGUMU_PROBE_OUTPUT_DIR under /tmp")?,
    );
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("config.output: {e}"))?;
    let temporary = std::env::temp_dir()
        .canonicalize()
        .map_err(|e| format!("config.temp_root: {e}"))?;
    if !parent.starts_with(temporary) {
        return Err("config.output: expected temporary directory".into());
    }
    let output = tempfile::Builder::new()
        .prefix("tool-latency-")
        .tempdir_in(parent)
        .map_err(|e| format!("output.create: {e}"))?;
    Ok(Settings {
        warmup: count("MAGUMU_PROBE_WARMUP", 2, 0)?,
        measured: count("MAGUMU_PROBE_SAMPLES", 5, 1)?,
        output: output.keep(),
        perf: std::env::var("MAGUMU_PERF").ok(),
        history: history::prepare()?,
        archive_bytes: archive::configured_bytes()?,
    })
}

fn random_utf8() -> ProbeResult<String> {
    let strategy = proptest::collection::vec(any::<u8>(), 96..=96);
    let bytes = strategy
        .new_tree(&mut TestRunner::default())
        .map_err(|e| format!("fixture.random: {e}"))?
        .current();
    let mut text = String::from("临时 UTF8 数据🙂\n");
    for byte in bytes {
        use std::fmt::Write;
        write!(text, "{byte:02x}")
            .map_err(|e| format!("fixture.encode: {e}"))?;
    }
    text.push('\n');
    Ok(text)
}

async fn install_models(
    app: &Application,
    endpoint: String,
) -> ProbeResult<(ProviderConfig, Models)> {
    let provider: ProviderConfig = serde_json::from_value(json!({
        "name": "local", "adapter": "openai-responses",
        "endpoint": endpoint,
        "models": [{"name": "probe", "model": "probe",
            "context_length": 128000, "max_output_tokens": 1024}]
    }))
    .map_err(|e| format!("provider.config: {e}"))?;
    let models =
        components::providers::install(app, std::slice::from_ref(&provider))
            .await
            .map_err(|e| format!("provider.install: {e}"))?;
    Ok((provider, models))
}

async fn drive_turns(
    client: &Client,
    root: &Path,
    total: usize,
    mut completed: tokio::sync::mpsc::Receiver<usize>,
    prior: &str,
    output: &Path,
) -> ProbeResult<Snapshot> {
    let agent = client
        .command(Command::CreateAgent {
            name: "HTTP边界探针".into(),
            role: "implementer".into(),
            model: "local/probe".into(),
            workspace: root.to_path_buf(),
        })
        .await
        .map_err(|e| format!("agent.create: {e}"))?;
    for index in 0..total {
        tokio::time::timeout(Duration::from_secs(125), async {
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: history::turn_text(index, prior),
                    blocks: vec![],
                })
                .await
                .map_err(|e| format!("turn.send: {e}"))?;
            let received = completed
                .recv()
                .await
                .ok_or_else(|| format!("turn.{index}: server_closed"))?;
            if received != index {
                return Err(format!("turn.{index}: completion_index_mismatch"));
            }
            let snapshot = wait_turn(client, turn).await?;
            history::observe_journal(output, root, index, &snapshot)
        })
        .await
        .map_err(|_| format!("turn.{index}: timeout_125s"))??;
    }
    client
        .snapshot()
        .await
        .map_err(|e| format!("snapshot.final: {e}"))
}

async fn wait_turn(client: &Client, turn: Id) -> ProbeResult<Snapshot> {
    loop {
        let snapshot = client
            .snapshot()
            .await
            .map_err(|e| format!("turn.snapshot: {e}"))?;
        let execution = &snapshot.turns[&turn].execution;
        if execution.state == TaskState::Completed {
            if !snapshot.tasks.is_empty() {
                return Err(
                    "turn.semantics: expected zero explicit tasks".into()
                );
            }
            return Ok(snapshot);
        }
        if matches!(execution.state, TaskState::Failed | TaskState::Cancelled) {
            return Err(format!("turn.terminal: {:?}", execution.error));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn exercise(
    app: &Application,
    root: &Path,
    settings: &Settings,
    expected: String,
    mut archive: Option<&mut archive::Archive>,
) -> ProbeResult<(Vec<Sample>, Snapshot, Option<usize>)> {
    tool_provider::install(app, root).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("server.bind: {e}"))?;
    let address = listener
        .local_addr()
        .map_err(|e| format!("server.address: {e}"))?;
    let store = AttachmentStore::new(root.join("attachments"));
    components::adapter::install_builtin_with_attachments(app, store.clone())
        .await
        .map_err(|e| format!("adapter.install: {e}"))?;
    let (provider, models) =
        install_models(app, format!("http://{address}/v1/responses")).await?;
    let mut config = AgentSettings::demo();
    config.providers = vec![provider];
    config.context_limit = 128000;
    config.output_reserve = 1024;
    config.roles[0].tools = vec!["fs.read".into()];
    let tools = Tools::in_application(app.clone());
    let _registrations = tools
        .builtins_with_attachments(store)
        .map_err(|e| format!("tools.install: {e}"))?;
    let (mut journal, mut snapshot) =
        Journal::open(&root.join("history.jsonl"))
            .map_err(|e| format!("journal.open: {e}"))?;
    if let Some(archive) = archive.as_deref_mut() {
        archive.seed(&mut snapshot, &mut journal)?;
        let seed = serde_json::to_vec_pretty(&archive.metadata())
            .map_err(|e| format!("archive.metadata: {e}"))?;
        std::fs::write(settings.output.join("archive-seed.json"), seed)
            .map_err(|e| format!("archive.metadata.write: {e}"))?;
    }
    let client = start_in_application(
        app.clone(),
        config,
        models,
        tools,
        journal,
        snapshot,
    )
    .map_err(|e| format!("client.start: {e}"))?
    .client;
    let result = async {
        let startup_bytes = if let Some(archive) = archive.as_deref() {
            let snapshot = client
                .snapshot()
                .await
                .map_err(|e| format!("archive.startup.snapshot: {e}"))?;
            Some(archive.verify(&snapshot, "startup")?)
        } else {
            None
        };
        let (samples, snapshot) =
            exchange(&client, root, listener, expected, settings).await?;
        Ok((samples, snapshot, startup_bytes))
    }
    .await;
    let shutdown =
        tokio::time::timeout(Duration::from_secs(60), client.shutdown())
            .await
            .map_err(|_| "client.shutdown: timeout_60s".to_string())?
            .map_err(|e| format!("client.shutdown: {e}"));
    drop(client);
    shutdown?;
    result
}

async fn exchange(
    client: &Client,
    root: &Path,
    listener: tokio::net::TcpListener,
    expected: String,
    settings: &Settings,
) -> ProbeResult<(Vec<Sample>, Snapshot)> {
    let (completed, receiver) = tokio::sync::mpsc::channel(1);
    let mut server = tokio::task::spawn_local(wire::serve(
        listener,
        expected,
        settings.warmup,
        settings.measured,
        completed,
        settings.history.clone(),
    ));
    let response = async {
        (&mut server)
            .await
            .map_err(|e| format!("server.join: {e}"))?
    };
    let result = tokio::try_join!(
        response,
        drive_turns(
            client,
            root,
            settings.warmup + settings.measured,
            receiver,
            &settings.history,
            &settings.output,
        ),
    );
    // 错误路径也取消并等待监听任务，释放所有回环连接。
    if !server.is_finished() {
        server.abort();
        let _ = server.await;
    }
    result
}

fn nearest_rank(sorted: &[f64], percentile: usize) -> f64 {
    sorted[(sorted.len() * percentile).div_ceil(100) - 1]
}

fn summary(samples: &[Sample], boundary: fn(&Sample) -> f64) -> Value {
    let mut measured: Vec<_> =
        samples.iter().filter(|s| !s.warmup).map(boundary).collect();
    measured.sort_by(f64::total_cmp);
    json!({
        "n": measured.len(), "unit": "ms", "method": "nearest_rank",
        "p50": nearest_rank(&measured, 50),
        "p95": nearest_rank(&measured, 95),
        "max": measured.last(),
    })
}

async fn run(settings: &Settings) -> ProbeResult<Value> {
    let root =
        tempfile::tempdir().map_err(|e| format!("fixture.tempdir: {e}"))?;
    let expected = random_utf8()?;
    let file_bytes = expected.len();
    std::fs::write(root.path().join("probe.txt"), &expected)
        .map_err(|e| format!("fixture.write: {e}"))?;
    let mut archive = archive::Archive::prepare(settings.archive_bytes)?;
    let _watch = archive.as_ref().map(archive::Archive::watch_requests);
    let app = Application::new();
    app.start().await.map_err(|e| format!("app.start: {e}"))?;
    let result =
        exercise(&app, root.path(), settings, expected, archive.as_mut()).await;
    tokio::time::timeout(Duration::from_secs(60), app.shutdown())
        .await
        .map_err(|_| "app.shutdown: timeout_60s".to_string())?
        .map_err(|e| format!("app.shutdown: {e}"))?;
    drop(app);
    let (mut samples, snapshot, startup_bytes) = result?;
    let (_journal, restored) =
        Journal::open(&root.path().join("history.jsonl"))
            .map_err(|e| format!("journal.reopen: {e}"))?;
    let journal_bytes = std::fs::metadata(root.path().join("history.jsonl"))
        .map_err(|e| format!("journal.metadata: {e}"))?
        .len();
    for (id, session) in &snapshot.sessions {
        if restored.sessions.get(id).map(|s| &s.messages)
            != Some(&session.messages)
        {
            return Err("journal.reopen: session messages differ".into());
        }
    }
    for sample in &mut samples {
        sample.turn_status = "completed";
    }
    let mut report = json!({
        "schema": "magumu.http_tool_latency/2", "date": "2026-12-02",
        "history_bytes": settings.history.len(), "file_bytes": file_bytes,
        "journal_final_bytes": journal_bytes,
        "journal_final_sequence": restored.sequence,
        "journal_observations": "journal-observations.jsonl",
        "history_policy": "first_turn_prior_retained_in_every_wire_input",
        "context_limit": 128000, "output_reserve": 1024,
        "usage_policy": "synthetic_ceil_wire_body_bytes_div4_input_output10",
        "estimated_input_policy": "unchanged_production_estimator",
        "boundaries": {
            "accept": "response_completed_flush_to_next_tcp_accept",
            "body": "response_completed_flush_to_next_body_read_and_parse"
        },
        "perf_env": settings.perf, "warmup": settings.warmup,
        "timing_mode": if settings.perf.as_deref() == Some("1") {
            "enabled"
        } else { "disabled" },
        "subscriber": "scoped_debug_json",
        "summary": {
            "flush_to_next_accept_ms": summary(
                &samples, |s| s.flush_to_next_accept_ms,
            ),
            "flush_to_next_body_ms": summary(
                &samples, |s| s.flush_to_next_body_ms,
            )
        },
        "samples": samples,
        "journal": "reopened_exact_messages", "cleanup": "closed"
    });
    if let Some(archive) = archive {
        let mut metadata = archive.metadata();
        metadata["startup_actual_bytes"] = json!(startup_bytes);
        metadata["final_actual_bytes"] =
            json!(archive.verify(&snapshot, "final")?);
        metadata["reopened_actual_bytes"] =
            json!(archive.verify(&restored, "reopen")?);
        report["archive"] = metadata;
    }
    Ok(report)
}

/// 通过显式环境输出目录与 --ignored 单独启用，常规 CI 跳过。
#[tokio::test(flavor = "current_thread")]
#[ignore = "真实 HTTP 边界测量；需显式临时输出目录"]
async fn real_http_tool_latency_probe() {
    let settings = settings().expect("probe configuration");
    let timing = std::fs::File::create(settings.output.join("timing.jsonl"))
        .expect("timing.create");
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_current_span(true)
        .with_span_list(true)
        .with_writer(std::sync::Mutex::new(timing))
        .finish();
    // 当前线程与 LocalSet 共用 scoped subscriber，覆盖全部关闭流程。
    let guard = tracing::subscriber::set_default(subscriber);
    let report = tokio::task::LocalSet::new().run_until(run(&settings)).await;
    drop(guard);
    let report = match report {
        Ok(report) => report,
        Err(stage) => json!({
            "status": "failed", "stage": stage,
            "perf_env": settings.perf,
            "subscriber": "scoped_debug_json"
        }),
    };
    let mut report = report;
    if settings.archive_bytes > 0 && report.get("stage").is_some() {
        report["archive_requested_bytes"] = json!(settings.archive_bytes);
        report["archive_seed_metadata"] = json!("archive-seed.json");
    }
    let path = settings.output.join("report.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap())
        .expect("output.write");
    let output = settings.output;
    println!("{}", json!({"output": output, "report": report}));
    assert!(report.get("stage").is_none(), "probe failed: {report}");
}
