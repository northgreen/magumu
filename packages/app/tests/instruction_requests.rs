//! 本地 HTTP 捕获真实请求和 Journal RequestRecord，包含在途重载与失败原子性。
use magumu::configuration::Config;
use magumu::sources::{self, *};
use magumu_context::{PromptInstructionsExt, RUNTIME_RULES, RecoveryStateExt};
use magumu_run_controller::*;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
async fn read_request(stream: &mut TcpStream) -> Value {
    let mut buffer = Vec::new();
    let header_end = loop {
        let mut block = [0u8; 4096];
        let n = stream.read(&mut block).await.unwrap();
        assert!(n > 0);
        buffer.extend_from_slice(&block[..n]);
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]);
    let length = headers
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    while buffer.len() < header_end + length {
        let mut block = [0; 4096];
        let n = stream.read(&mut block).await.unwrap();
        assert!(n > 0);
        buffer.extend_from_slice(&block[..n]);
    }
    serde_json::from_slice(&buffer[header_end..header_end + length]).unwrap()
}
async fn respond(stream: &mut TcpStream) {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes()).await.unwrap();
    stream.write_all(body.as_bytes()).await.unwrap();
}
async fn send_message(client: &Client, agent: Id, text: &str) -> Id {
    client
        .command(Command::SendMessage {
            agent,
            text: text.into(),
            blocks: vec![],
        })
        .await
        .unwrap()
}

/// 创建后立即改盘；首请求、后续请求和新 Agent 的正文分别可观测。
#[tokio::test(flavor = "current_thread")]
async fn agent_creation_freezes_before_first_request_and_new_agent_reads_latest()
 {
    tokio::task::LocalSet::new()
        .run_until(agent_creation_requests())
        .await;
}

async fn agent_creation_requests() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let global = temp.path().join("global");
    fs::create_dir_all(project.join(".git")).unwrap();
    let seed = temp.path().file_name().unwrap().to_string_lossy();
    let initial = format!("创建时指令_{seed}");
    let updated = format!("后续创建指令_{seed}");
    let paths = [
        global.join("AGENTS.md"),
        project.join("AGENTS.md"),
        project.join(".magumu/APPEND_SYSTEM.md"),
    ];
    for (index, path) in paths.iter().enumerate() {
        write(path, &format!("{initial}_{index}"));
    }
    let store = InstructionStore::open(InstructionLoader {
        global: global.clone(),
        project: ProjectScope::discover(&project, &project, true).unwrap(),
    })
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (captured, mut requests) = mpsc::channel(3);
    let server = tokio::task::spawn_local(async move {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            captured
                .send(read_request(&mut stream).await)
                .await
                .unwrap();
            respond(&mut stream).await;
        }
    });
    let mut config = Config::demo();
    config.roles.truncate(1);
    config.roles[0].tools.clear();
    config.providers = serde_json::from_value(serde_json::json!([{
        "name": "loopback", "adapter": "openai-chat-completions",
        "endpoint": endpoint,
        "models": [{
            "name": "main", "model": "generated-snapshot-test",
            "context_length": 128000, "output_reserve": 1024
        }]
    }]))
    .unwrap();
    let role = config.roles[0].name.clone();
    let mut source_config = ConfigSnapshot::demo();
    source_config.config = config.clone();
    let app = Application::new();
    app.start().await.unwrap();
    install_prompt_host(&app, &global, &project, store, &source_config).await;
    let model = HttpModel::new(&HttpModelSettings {
        name: "loopback".into(),
        endpoint,
        model: "generated-snapshot-test".into(),
        api_key_env: None,
        api_key: None,
        timeouts: ModelTimeouts::default(),
    })
    .unwrap();
    let models = BTreeMap::from([(
        "loopback/main".into(),
        Rc::new(model) as Rc<dyn Model>,
    )]);
    let client = start_in_application(
        app.clone(),
        config.agent,
        models,
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap()
    .client;
    let agent = client
        .command(Command::CreateAgent {
            name: format!("first-{seed}"),
            role: role.clone(),
            model: "loopback/main".into(),
            workspace: project.clone(),
        })
        .await
        .unwrap();
    for path in &paths {
        fs::write(path, [0xff]).unwrap();
    }
    let mut systems = Vec::new();
    for index in 0..2 {
        let turn =
            send_message(&client, agent, &format!("业务输入_{index}_{seed}"))
                .await;
        let request =
            tokio::time::timeout(Duration::from_secs(15), requests.recv())
                .await
                .unwrap()
                .unwrap();
        let system = request["messages"][0]["content"].as_str().unwrap();
        for source in 0..paths.len() {
            assert!(system.contains(&format!("{initial}_{source}")));
        }
        assert!(!system.contains(&updated));
        systems.push(system.to_owned());
        completed(&client, turn).await;
    }
    assert_eq!(systems[0], systems[1]);
    for (index, path) in paths.iter().enumerate() {
        write(path, &format!("{updated}_{index}"));
    }
    let next = client
        .command(Command::CreateAgent {
            name: format!("next-{seed}"),
            role,
            model: "loopback/main".into(),
            workspace: project,
        })
        .await
        .unwrap();
    let turn = send_message(&client, next, &format!("新业务输入_{seed}")).await;
    let request =
        tokio::time::timeout(Duration::from_secs(15), requests.recv())
            .await
            .unwrap()
            .unwrap();
    let system = request["messages"][0]["content"].as_str().unwrap();
    assert!(!system.contains(&initial));
    for source in 0..paths.len() {
        assert!(system.contains(&format!("{updated}_{source}")));
    }
    completed(&client, turn).await;
    server.await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
async fn completed(client: &Client, turn: Id) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            match snapshot.turns[&turn].execution.state {
                TaskState::Completed => return snapshot,
                TaskState::Failed => {
                    panic!(
                        "turn failed: {:?}",
                        snapshot.turns[&turn].execution.error
                    )
                }
                _ => {
                    events.recv().await.unwrap();
                }
            }
        }
    })
    .await
    .unwrap()
}

async fn install_prompt_host(
    app: &Application,
    global: &Path,
    project: &Path,
    store: InstructionStore,
    config: &ConfigSnapshot,
) {
    let scope = ProjectScope::discover(project, project, true).unwrap();
    let model_prompts = sources::model_prompts::ModelPrompts::new(
        global.into(),
        scope.clone(),
        config,
    )
    .unwrap();
    sources::service::install(
        app,
        store.with_model_prompts(model_prompts),
        sources::service::ConfigInventory {
            sources: vec![],
            winners: vec![],
        },
    )
    .await
    .unwrap();
    let skills = sources::skills::SkillCatalog::open(
        global.into(),
        scope.clone(),
        Default::default(),
    )
    .unwrap();
    sources::skills::service::install(app, skills)
        .await
        .unwrap();
    sources::context::install_with_runtime(app, "en-US".into())
        .await
        .unwrap();
}
#[tokio::test(flavor = "current_thread")]
async fn explicit_reload_keeps_existing_agent_http_requests_frozen() {
    tokio::task::LocalSet::new()
        .run_until(actual_requests(false))
        .await;
}
#[tokio::test(flavor = "current_thread")]
async fn file_role_override_and_restored_journal_receive_one_shared_runtime() {
    tokio::task::LocalSet::new()
        .run_until(actual_requests(true))
        .await;
}

/// 默认角色逐字沿用编译内嵌正文；角色与模型层只增补各自规则。
#[tokio::test(flavor = "current_thread")]
async fn default_role_keeps_entire_embedded_runtime_in_real_request() {
    tokio::task::LocalSet::new()
        .run_until(default_request())
        .await;
}

async fn default_request() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let global = temp.path().join("global");
    fs::create_dir_all(project.join(".git")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (sender, received) = oneshot::channel();
    let server = tokio::task::spawn_local(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        sender.send(read_request(&mut stream).await).unwrap();
        respond(&mut stream).await;
    });
    let mut config = Config::demo();
    config.agent.runtime_time = Some(std::time::UNIX_EPOCH);
    config.providers = serde_json::from_value(serde_json::json!([{
        "name": "default-provider",
        "adapter": "openai-chat-completions",
        "endpoint": endpoint,
        "models": [{
            "name": "coding",
            "model": "gpt-4.1",
            "context_length": 128000,
            "output_reserve": 1024
        }]
    }]))
    .unwrap();
    let role = config.roles[0].clone();
    let mut snapshot = ConfigSnapshot::demo();
    snapshot.config = config.clone();
    let store = InstructionStore::open(InstructionLoader {
        global: global.clone(),
        project: ProjectScope::discover(&project, &project, true).unwrap(),
    })
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    install_prompt_host(&app, &global, &project, store, &snapshot).await;
    let tools = Tools::in_application(app.clone());
    let _registrations = tools.builtins().unwrap();
    let http = HttpModel::new(&HttpModelSettings {
        name: "default-provider".into(),
        endpoint,
        model: "gpt-4.1".into(),
        api_key_env: None,
        api_key: None,
        timeouts: ModelTimeouts::default(),
    })
    .unwrap();
    let models: Models = BTreeMap::from([(
        "default-provider/coding".into(),
        Rc::new(http) as Rc<dyn Model>,
    )]);
    let client = start_in_application(
        app.clone(),
        config.agent,
        models,
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "default-role".into(),
            role: role.name.clone(),
            model: "default-provider/coding".into(),
            workspace: project.clone(),
        })
        .await
        .unwrap();
    let preview = client
        .inspect_context(ContextInspectionRequest {
            agent,
            draft: Some("默认角色的运行数据".into()),
        })
        .await
        .unwrap()
        .request
        .unwrap();
    let turn = send_message(&client, agent, "默认角色的运行数据").await;
    // 保留原等待预算，超时仅补充最后可观测状态。
    let request = tokio::time::timeout(Duration::from_secs(15), received).await;
    let request = match request {
        Ok(received) => received.unwrap(),
        Err(error) => {
            let server_finished = server.is_finished();
            let snapshot = client.snapshot().await;
            match snapshot {
                Ok(snapshot) => panic!(
                    "HTTP request timeout: {error}; turn={turn}; \
                     server_finished={server_finished}; execution={:#?}",
                    snapshot.turns.get(&turn).map(|turn| &turn.execution)
                ),
                Err(snapshot_error) => panic!(
                    "HTTP request timeout: {error}; turn={turn}; \
                     server_finished={server_finished}; \
                     snapshot_error={snapshot_error:?}"
                ),
            }
        }
    };
    let body = request["messages"][0]["content"].as_str().unwrap();
    assert_eq!(body, preview.messages[0].content);
    assert!(body.starts_with(RUNTIME_RULES));
    assert_eq!(body.matches(RUNTIME_RULES).count(), 1);
    assert!(body.contains(&role.system_prompt));
    assert!(body.contains("[模型专属规则：gpt-4.1]"));
    let runtime =
        request["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
    for value in ["1970-01-01", "en-US", "gpt-4.1", "default-provider"] {
        assert!(runtime.contains(value));
    }
    assert!(runtime.contains(project.to_str().unwrap()));
    completed(&client, turn).await;
    server.await.unwrap();
    client.shutdown().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn actual_requests(file_role: bool) {
    // 准备：隔离目录、可信工作树、可阻塞首个请求的本地 SSE 服务和同一 Application。
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let global = temp.path().join("global");
    write(
        &global.join("skills/g/SKILL.md"),
        concat!(
            "---\nname: global-skill\ndescription: GLOBAL_SKILL_METADATA\n",
            "---\nGLOBAL_SKILL_PRIVATE_BODY\n",
        ),
    );
    write(
        &project.join(".magumu/skills/p/SKILL.md"),
        concat!(
            "---\nname: project-skill\ndescription: PROJECT_SKILL_METADATA\n",
            "---\nPROJECT_SKILL_PRIVATE_BODY\n",
        ),
    );
    write(&global.join("AGENTS.md"), "GLOBAL_OLD");
    write(&global.join("APPEND_SYSTEM.md"), "GLOBAL_APPEND_SHADOWED");
    write(&project.join("AGENTS.md"), "PROJECT_RULE");
    write(&project.join(".magumu/APPEND_SYSTEM.md"), "PROJECT_APPEND");
    let store = InstructionStore::open(InstructionLoader {
        global: global.clone(),
        project: ProjectScope::discover(&project, &project, true).unwrap(),
    })
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (captured, mut requests) = mpsc::channel(4);
    let (release, wait) = oneshot::channel();
    let server = tokio::task::spawn_local(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        captured.send(read_request(&mut first).await).await.unwrap();
        wait.await.unwrap();
        respond(&mut first).await;
        for _ in 0..if file_role { 5 } else { 6 } {
            let (mut stream, _) = listener.accept().await.unwrap();
            captured
                .send(read_request(&mut stream).await)
                .await
                .unwrap();
            respond(&mut stream).await;
        }
    });
    let app = Application::new();
    app.start().await.unwrap();
    let mut config = Config::demo();
    config.agent.runtime_time =
        Some(std::time::UNIX_EPOCH + Duration::from_secs(1_796_006_400));
    config.roles.truncate(1);
    config.roles[0].name = "custom-interactive".into();
    config.roles[0].system_prompt = "ROLE_SECTION".into();
    config.roles[0].tools.clear();
    if file_role {
        let role_file = temp.path().join("custom-role.md");
        write(&role_file, "ROLE_SECTION");
        config.roles[0].system_prompt.clear();
        config.roles[0].system_prompt_file = Some(role_file);
        let config_file = temp.path().join("config.json");
        write(&config_file, &serde_json::to_string(&config).unwrap());
        config = Config::load(&config_file).unwrap();
        config.agent.runtime_time =
            Some(std::time::UNIX_EPOCH + Duration::from_secs(1_796_006_400));
    }
    config.providers = serde_json::from_value(serde_json::json!([{
        "name": "loopback",
        "adapter": "openai-chat-completions",
        "endpoint": endpoint,
        "models": [{
            "name": "main",
            "model": "local-test",
            "context_length": 128000,
            "output_reserve": 1024
        }]
    }]))
    .unwrap();
    let mut mirror = config.providers[0].clone();
    mirror.name = "mirror".into();
    config.providers.push(mirror);
    let expected_model_layer = if file_role {
        let model_file = project.join("model-prompts/explicit.md");
        write(&model_file, "EXPLICIT_MODEL_LAYER");
        config.providers[0].models[0].prompt_file = Some(model_file);
        let config_file = temp.path().join("model-override-config.json");
        config.roles[0].system_prompt.clear();
        write(&config_file, &serde_json::to_string(&config).unwrap());
        config = Config::load(&config_file).unwrap();
        config.agent.runtime_time =
            Some(std::time::UNIX_EPOCH + Duration::from_secs(1_796_006_400));
        "EXPLICIT_MODEL_LAYER"
    } else {
        "PROJECT_MODEL_LAYER"
    };
    let source_config = if file_role {
        let mut snapshot = load_config(&ConfigSelection {
            explicit: Some(temp.path().join("model-override-config.json")),
            environment: None,
            directories: UserDirectories {
                config: global.clone(),
                state: temp.path().join("state"),
                cache: temp.path().join("cache"),
            },
            project: project.clone(),
            project_trusted: true,
        })
        .unwrap();
        snapshot.config.agent.runtime_time = config.agent.runtime_time;
        snapshot
    } else {
        let mut snapshot = ConfigSnapshot::demo();
        snapshot.config = config.clone();
        snapshot
    };
    write(
        &project.join(".magumu/model-prompts/local-test.md"),
        "PROJECT_MODEL_LAYER",
    );
    write(
        &global.join("model-prompts/local-test.md"),
        "GLOBAL_MODEL_SHADOWED",
    );
    install_prompt_host(&app, &global, &project, store, &source_config).await;
    let mut restored_config = config.clone();
    // 新应用拥有新启动日期；恢复的旧RequestRecord仍保留原事实。
    restored_config.agent.runtime_time = config
        .agent
        .runtime_time
        .map(|time| time + Duration::from_secs(2 * 86_400));
    let role = config.roles[0].name.clone();
    let model = HttpModel::new(&HttpModelSettings {
        name: "loopback".into(),
        endpoint,
        model: "local-test".into(),
        api_key_env: None,
        api_key: None,
        timeouts: ModelTimeouts::default(),
    })
    .unwrap();
    let model = Rc::new(model) as Rc<dyn Model>;
    let models: Models = BTreeMap::from([
        ("loopback/main".into(), model.clone()),
        ("mirror/main".into(), model),
    ]);
    let restored_models = models.clone();
    let tools = Tools::in_application(app.clone());
    let journal_path = temp.path().join("state/journal.jsonl");
    let (journal, initial) = Journal::open(&journal_path).unwrap();
    let client = start_in_application(
        app.clone(),
        config.agent,
        models,
        tools,
        journal,
        initial,
    )
    .map(|started| started.client)
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "synthetic".into(),
            role: role.clone(),
            model: "loopback/main".into(),
            workspace: project.clone(),
        })
        .await
        .unwrap();
    let preview = client
        .inspect_context(ContextInspectionRequest {
            agent,
            draft: Some("TASK_DATA_ONLY".into()),
        })
        .await
        .unwrap();
    let preview_system = &preview.request.as_ref().unwrap().messages[0].content;
    let model_marker = format!(
        "MODEL_UPDATED_{}",
        temp.path().file_name().unwrap().to_string_lossy()
    );
    let model_path = if file_role {
        project.join("model-prompts/explicit.md")
    } else {
        project.join(".magumu/model-prompts/local-test.md")
    };
    write(&model_path, &model_marker);
    let role_marker = format!(
        "ROLE_UPDATED_{}",
        temp.path().file_name().unwrap().to_string_lossy()
    );
    let expected_role = client.snapshot().await.unwrap().roles[&role].clone();
    client
        .command(Command::UpdateRolePrompt {
            role: role.clone(),
            expected: expected_role,
            prompt: role_marker.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        client.snapshot().await.unwrap().roles[&role].system_prompt,
        role_marker
    );
    // 配置接受修改，检视和下一真实请求仍读取此前发布的正文。
    let after_edit = client
        .inspect_context(ContextInspectionRequest {
            agent,
            draft: Some("TASK_DATA_ONLY".into()),
        })
        .await
        .unwrap();
    assert_eq!(
        after_edit.request.unwrap().messages[0].content,
        *preview_system
    );
    let first_turn = send_message(&client, agent, "TASK_DATA_ONLY").await;
    // 触发并断言：首请求停在服务端，核对 system/role/task 的实际线上位置。
    let first = tokio::time::timeout(Duration::from_secs(15), requests.recv())
        .await
        .unwrap()
        .unwrap();
    let old_system =
        first["messages"][0]["content"].as_str().unwrap().to_owned();
    assert_eq!(&old_system, preview_system);
    assert!(old_system.contains(expected_model_layer));
    assert!(!old_system.contains("GLOBAL_MODEL_SHADOWED"));
    let runtime =
        first["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap();
    assert!(runtime.contains("en-US"));
    assert!(runtime.contains("local-test"));
    assert!(runtime.contains("loopback"));
    assert!(runtime.contains("UTC 日期"));
    assert!(runtime.contains("2026-11-30"));
    assert!(runtime.contains(project.to_str().unwrap()));
    assert!(!old_system.contains("GMT"));
    let preview_runtime = &preview
        .request
        .as_ref()
        .unwrap()
        .messages
        .last()
        .unwrap()
        .content;
    for field in ["en-US", "local-test", "loopback", "2026-11-30"] {
        assert!(preview_runtime.contains(field));
    }
    assert!(old_system.contains("GLOBAL_SKILL_METADATA"));
    assert!(old_system.contains("PROJECT_SKILL_METADATA"));
    assert!(!old_system.contains("SKILL_PRIVATE_BODY"));
    let fragments = [
        RUNTIME_RULES,
        "GLOBAL_OLD",
        "PROJECT_RULE",
        "ROLE_SECTION",
        "PROJECT_APPEND",
    ];
    let positions = fragments.map(|f| old_system.find(f).unwrap());
    assert!(positions.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(old_system.matches(RUNTIME_RULES).count(), 1);
    assert!(!old_system.contains("[history.read 能力指导]"));
    assert!(!old_system.contains("[ctx_expand 能力指导]"));
    assert!(!old_system.contains("TASK_DATA_ONLY"));
    assert!(!old_system.contains("GLOBAL_APPEND_SHADOWED"));
    let user = first["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["role"] == "user"
                && message["content"].as_str() == Some("TASK_DATA_ONLY")
        })
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(user.contains("TASK_DATA_ONLY"));
    assert_eq!(user.as_bytes(), b"TASK_DATA_ONLY");
    let scope = app
        .scope(
            "source_test",
            vec!["app.sources/v3".into(), "app.skills/v2".into()],
        )
        .await
        .unwrap();
    let sources = sources::service::SourceServiceClient::new(
        scope.require("app.sources/v3").await.unwrap(),
        scope.context(),
    )
    .unwrap();
    write(&global.join("AGENTS.md"), "GLOBAL_NEW");
    // 触发：在首请求尚未返回时重载，随后放行旧响应并发送第二次请求。
    assert_eq!(
        sources
            .reload_instructions()
            .await
            .unwrap()
            .unwrap()
            .generation,
        2
    );
    release.send(()).unwrap();
    let old_snapshot = completed(&client, first_turn).await;
    let old_run = old_snapshot
        .runs
        .values()
        .find(|run| {
            run.subject == ExecutionSubject::ConversationTurn(first_turn)
        })
        .unwrap();
    assert_eq!(old_run.requests[0].system_prompt, old_system);
    let provenance = old_run.requests[0].instructions.as_ref().unwrap();
    assert_eq!(
        provenance
            .sources
            .iter()
            .filter(|source| {
                source.path == "embedded:agent/prompts/runtime.md"
            })
            .count(),
        1
    );
    assert!(provenance.sources.iter().any(|source| {
        source.scope == "role"
            && if file_role {
                source.path.ends_with("custom-role.md")
            } else {
                source.path == "role:custom-interactive"
            }
    }));
    let effective_role = &old_snapshot.roles["custom-interactive"];
    assert_eq!(effective_role.tools, restored_config.roles[0].tools);
    assert_eq!(effective_role.write, restored_config.roles[0].write);
    assert_eq!(effective_role.execute, restored_config.roles[0].execute);
    assert_eq!(effective_role.manage, restored_config.roles[0].manage);
    assert_eq!(provenance.generation, 1);
    assert!(!old_system.contains(&provenance.digest));
    assert!(
        provenance
            .sources
            .iter()
            .any(|source| source.path.ends_with("AGENTS.md"))
    );
    let second_turn = send_message(&client, agent, "SECOND_DATA").await;
    let second = requests.recv().await.unwrap();
    let new_system = second["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(new_system, old_system);
    assert_eq!(new_system.matches(RUNTIME_RULES).count(), 1);
    assert!(new_system.contains("GLOBAL_OLD"));
    assert!(!new_system.contains("instruction snapshot generation="));
    let second_snapshot = completed(&client, second_turn).await;
    let second_record = &second_snapshot
        .runs
        .values()
        .find(|run| {
            run.subject == ExecutionSubject::ConversationTurn(second_turn)
        })
        .unwrap()
        .requests[0];
    assert_eq!(second_record.instructions.as_ref().unwrap().generation, 1);
    assert_eq!(
        second_record.instructions.as_ref().unwrap().digest,
        provenance.digest
    );
    verify_recovery_adapter(&app, &project).await;
    // 有效UI快照覆盖headless启动语言，下一次准备实时读取，稳定前缀沿用。
    let desktop = magumu_tui::components::DesktopSession::mount(
        &client,
        magumu_tui::Bindings::default(),
    )
    .await
    .unwrap();
    let locale_scope = app
        .scope_root(
            "runtime.locale.test",
            vec![magumu_tui::localization::CONTROL.into()],
        )
        .await
        .unwrap();
    let locale = magumu_tui::localization::LocaleControlClient::new(
        locale_scope
            .require(magumu_tui::localization::CONTROL)
            .await
            .unwrap(),
        locale_scope.context(),
    )
    .unwrap();
    for language in [magumu_i18n::Locale::English, magumu_i18n::Locale::Chinese]
    {
        let status = locale.status().await.unwrap().unwrap();
        locale
            .select(status.revision, language)
            .await
            .unwrap()
            .unwrap();
        let preview = client
            .inspect_context(ContextInspectionRequest { agent, draft: None })
            .await
            .unwrap();
        let request = preview.request.unwrap();
        assert_eq!(request.messages[0].content, new_system);
        assert!(
            request
                .messages
                .last()
                .unwrap()
                .content
                .contains(language.as_str())
        );
    }
    // 同内容重载可以推进审计代次，但不能改变模型系统正文或M0/M1。
    let reloaded = sources.reload_instructions().await.unwrap().unwrap();
    assert!(reloaded.generation > 2);
    let mut changed_role =
        client.snapshot().await.unwrap().roles[&role].clone();
    changed_role.system_prompt = format!("NEXT_{role_marker}");
    client
        .command(Command::UpdateRole(changed_role))
        .await
        .unwrap();
    // 失败重载不能把已读成功的全局文件半发布。
    write(&global.join("AGENTS.md"), "NOT_PUBLISHED");
    write(&model_path, " \n\t");
    assert_eq!(
        sources
            .reload_instructions()
            .await
            .unwrap()
            .unwrap_err()
            .kind,
        SourceErrorKind::InvalidConfig
    );
    let failed_model = client
        .inspect_context(ContextInspectionRequest { agent, draft: None })
        .await
        .unwrap();
    assert_eq!(
        failed_model.request.unwrap().messages[0].content,
        new_system
    );
    assert_eq!(
        sources.instruction_sources().await.unwrap().generation,
        reloaded.generation
    );
    write(&model_path, "MODEL_NOT_PUBLISHED");
    fs::write(project.join("AGENTS.md"), [0xff]).unwrap();
    assert_eq!(
        sources
            .reload_instructions()
            .await
            .unwrap()
            .unwrap_err()
            .kind,
        SourceErrorKind::InvalidEncoding
    );
    let third_turn = send_message(&client, agent, "THIRD_DATA").await;
    let third = requests.recv().await.unwrap();
    assert!(
        third["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("2026-11-30")
    );
    assert!(
        third["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("zh-CN")
    );
    assert_eq!(
        third["messages"][0]["content"].as_str().unwrap(),
        new_system
    );
    let final_snapshot = completed(&client, third_turn).await;
    let third_record = &final_snapshot
        .runs
        .values()
        .find(|run| {
            run.subject == ExecutionSubject::ConversationTurn(third_turn)
        })
        .unwrap()
        .requests[0];
    assert_eq!(
        third_record.instructions.as_ref().unwrap().generation,
        provenance.generation
    );
    let previous = second["messages"].as_array().unwrap();
    let current = third["messages"].as_array().unwrap();
    assert_eq!(
        &previous[..previous.len() - 1],
        &current[..previous.len() - 1],
        "审计元数据改变不能破坏已经物化的前缀"
    );
    assert_eq!(
        final_snapshot
            .runs
            .values()
            .find(
                |r| r.subject == ExecutionSubject::ConversationTurn(first_turn)
            )
            .unwrap()
            .requests[0]
            .system_prompt,
        old_system
    );
    let other = temp.path().join("other-worktree");
    // 新模型目标允许建立自己的快照，使用当前已发布正文作对照。
    write(&model_path, &model_marker);
    if !file_role {
        client
            .command(Command::ChangeModel {
                agent,
                model: "mirror/main".into(),
            })
            .await
            .unwrap();
        let turn = send_message(&client, agent, "MIRROR_DATA").await;
        let mirrored = requests.recv().await.unwrap();
        let mirrored_system =
            mirrored["messages"][0]["content"].as_str().unwrap();
        assert!(mirrored_system.contains("GLOBAL_OLD"));
        assert!(!mirrored_system.contains("GLOBAL_NEW"));
        assert!(
            mirrored["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("mirror")
        );
        completed(&client, turn).await;
        client
            .command(Command::ChangeModel {
                agent,
                model: "loopback/main".into(),
            })
            .await
            .unwrap();
    }
    verify_skill_revocation(&scope, &client, agent, &project, &mut requests)
        .await;
    // 断言：另一工作树只收到全局规则，不继承已批准项目的正文或信任。
    fs::create_dir_all(other.join(".jj")).unwrap();
    write(&other.join("AGENTS.md"), "OTHER_UNTRUSTED_PROJECT");
    let other_agent = client
        .command(Command::CreateAgent {
            name: "other".into(),
            role,
            model: "loopback/main".into(),
            workspace: other,
        })
        .await
        .unwrap();
    let fourth_turn =
        send_message(&client, other_agent, "OTHER_TASK_DATA").await;
    let fourth = requests.recv().await.unwrap();
    let other_system = fourth["messages"][0]["content"].as_str().unwrap();
    assert!(other_system.contains("NOT_PUBLISHED"));
    assert!(other_system.contains("GLOBAL_APPEND_SHADOWED"));
    assert!(!other_system.contains("GLOBAL_NEW"));
    assert!(!other_system.contains("PROJECT_RULE"));
    assert!(other_system.contains("GLOBAL_SKILL_METADATA"));
    assert!(!other_system.contains("PROJECT_SKILL_METADATA"));
    assert!(!other_system.contains("OTHER_UNTRUSTED_PROJECT"));
    assert!(other_system.contains(if file_role {
        &model_marker
    } else {
        "GLOBAL_MODEL_SHADOWED"
    }));
    assert!(!other_system.contains("PROJECT_MODEL_LAYER"));
    completed(&client, fourth_turn).await;
    // 回收：先关闭短 Scope，再等待应用组件和本地服务全部退出。
    scope.close().await.unwrap();
    locale_scope.close().await.unwrap();
    desktop.close().await.unwrap();
    app.shutdown().await.unwrap();
    let (journal, restored) = Journal::open(&journal_path).unwrap();
    assert_eq!(
        restored.runs[&old_run.id].requests[0].system_prompt,
        old_system
    );
    write(&global.join("AGENTS.md"), "GLOBAL_NEW");
    write(&project.join("AGENTS.md"), "PROJECT_RULE");
    write(&model_path, expected_model_layer);
    let restored_store = InstructionStore::open(InstructionLoader {
        global: global.clone(),
        project: ProjectScope::discover(&project, &project, true).unwrap(),
    })
    .unwrap();
    let restored_app = Application::new();
    restored_app.start().await.unwrap();
    install_prompt_host(
        &restored_app,
        &global,
        &project,
        restored_store,
        &source_config,
    )
    .await;
    let restored_client = start_in_application(
        restored_app.clone(),
        restored_config.agent,
        restored_models,
        Tools::in_application(restored_app.clone()),
        journal,
        restored,
    )
    .map(|started| started.client)
    .unwrap();
    let restored_turn =
        send_message(&restored_client, agent, "RESTORED_DATA").await;
    let restored_request = requests.recv().await.unwrap();
    let restored_system =
        restored_request["messages"][0]["content"].as_str().unwrap();
    assert!(
        restored_request["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("2026-12-02")
    );
    assert_eq!(restored_system.matches(RUNTIME_RULES).count(), 1);
    assert!(restored_system.contains("ROLE_SECTION"));
    assert!(restored_system.contains(expected_model_layer));
    let restored_snapshot = completed(&restored_client, restored_turn).await;
    assert_eq!(
        restored_snapshot.runs[&old_run.id].requests[0].system_prompt,
        old_system
    );
    restored_client.shutdown().await.unwrap();
    restored_app.shutdown().await.unwrap();
    server.await.unwrap();
}

/// 同一真实 agent 撤回项目技能后，下一 HTTP 请求剔除目录且旧使用被拒绝。
async fn verify_skill_revocation(
    scope: &composition_host::Scope,
    client: &Client,
    agent: Id,
    project: &Path,
    requests: &mut mpsc::Receiver<Value>,
) {
    let service = sources::skills::service::SkillServiceClient::new(
        scope.require("app.skills/v2").await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let old = service.snapshot().await.unwrap();
    service.revoke_project().await.unwrap().unwrap();
    let denied = service
        .expand_for(
            project.to_path_buf().into(),
            "project-skill".into(),
            old.generation,
            String::new(),
        )
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(denied.kind, SourceErrorKind::OutsideTrustedRoot);
    let missing = project.join("missing-skill-workspace");
    let failure = service
        .expand_for(
            missing.clone().into(),
            "project-skill".into(),
            old.generation,
            String::new(),
        )
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(
        failure.into_agent_error(),
        Error::WorkspaceUnavailable(magumu_session_api::WorkspaceDiagnostic {
            path: missing.display().to_string(),
            reason: magumu_session_api::WorkspaceFailure::Missing,
            operation: magumu_session_api::WorkspaceOperation::OpenWorkspace,
        }),
    );
    let turn =
        send_message(client, agent, "AFTER_SKILL_TRUST_REVOCATION").await;
    let request = requests.recv().await.unwrap();
    let system = request["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("GLOBAL_SKILL_METADATA"));
    assert!(!system.contains("PROJECT_SKILL_METADATA"));
    assert!(!system.contains("SKILL_PRIVATE_BODY"));
    assert!(
        request
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty))
    );
    completed(client, turn).await;
}

/// 同一生产适配器必须同时保留投影、旧原文恢复、字面检索和指令来源。
async fn verify_recovery_adapter(app: &Application, workspace: &Path) {
    use magumu_run_controller::components::context::*;
    let mut session = Session {
        id: 902,
        messages: vec![
            Message::text("user", "OLD_RECOVERABLE_DATA"),
            Message::text("assistant", "middle"),
            Message::text("user", "latest"),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    let source = session.recovery.sources[0].reference.clone();
    session
        .recovery
        .reduce(&session.messages, source.clone(), 1)
        .unwrap();
    session.recovery.rebuild(
        &session.messages,
        3,
        &magumu_run_controller::ProjectionProtection {
            recent_tokens: 1,
            ..Default::default()
        },
        true,
        "adapter_test",
    );
    let scope = app
        .scope("adapter_recovery", vec![INTERFACE.into()])
        .await
        .unwrap();
    let context = ContextServiceClient::new(
        scope.require(INTERFACE).await.unwrap(),
        scope.context(),
    )
    .unwrap();
    let output = context
        .project(Projection {
            role: None,
            workspace: workspace.to_path_buf().into(),
            session: session.clone(),
            builder: ContextBuilder {
                limit: 32768,
                output_reserve: 4096,
                margin: 512,
            },
            system: PromptInstructions::interactive("ROLE_SECTION"),
            live: "TASK_DATA_ONLY".into(),
            tools: vec![],
            model: "loopback/main".into(),
        })
        .await
        .unwrap()
        .unwrap();
    assert!(
        !output
            .messages
            .iter()
            .any(|message| message.content.contains("OLD_RECOVERABLE_DATA"))
    );
    assert!(output.messages[0].content.contains("GLOBAL_NEW"));
    assert!(output.messages[0].content.contains("ROLE_SECTION"));
    assert_eq!(output.instructions.unwrap().generation, 2);
    let found = context
        .search(HistorySearch {
            session: session.clone(),
            query: "OLD_RECOVERABLE_DATA".into(),
            limit: 4,
        })
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    let page = context
        .expand(RecoveryRead {
            session,
            source,
            offset: 0,
            limit: 100,
        })
        .await
        .unwrap()
        .unwrap();
    assert!(page.text.contains("OLD_RECOVERABLE_DATA"));
    scope.close().await.unwrap();
}
#[path = "../../run-controller/tests/support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
