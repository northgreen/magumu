//! 本地 HTTP 捕获真实请求和 Journal RequestRecord，包含在途重载与失败原子性。
use next_agent::*;
use next_agents::sources::{self, *};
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
async fn assign(client: &Client, agent: Id, title: &str) -> Id {
    let task = client
        .command(Command::CreateTask {
            title: title.into(),
            acceptance: "TASK_ACCEPTANCE_DATA".into(),
            parent: None,
            dependencies: vec![],
        })
        .await
        .unwrap();
    client
        .command(Command::Assign {
            task,
            agent,
            revision: 0,
        })
        .await
        .unwrap();
    task
}
async fn completed(client: &Client, task: Id) -> Snapshot {
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let snapshot = client.snapshot().await.unwrap();
            match snapshot.tasks[&task].state {
                TaskState::AwaitingReview => return snapshot,
                TaskState::Failed => panic!("task failed: {:?}", snapshot.tasks[&task].error),
                _ => {
                    events.recv().await.unwrap();
                }
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test(flavor = "current_thread")]
async fn reload_changes_next_http_request_and_not_in_flight_request_record() {
    tokio::task::LocalSet::new()
        .run_until(actual_requests())
        .await;
}
async fn actual_requests() {
    // 准备：隔离目录、可信工作树、可阻塞首个请求的本地 SSE 服务和同一 Application。
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let global = temp.path().join("global");
    write(&global.join("AGENTS.md"), "GLOBAL_OLD");
    write(&global.join("APPEND_SYSTEM.md"), "GLOBAL_APPEND_SHADOWED");
    write(&project.join("AGENTS.md"), "PROJECT_RULE");
    write(
        &project.join(".next-agents/APPEND_SYSTEM.md"),
        "PROJECT_APPEND",
    );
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
        for _ in 0..3 {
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
    sources::service::install(
        &app,
        store.clone(),
        sources::service::ConfigInventory {
            sources: vec![],
            winners: vec![],
        },
    )
    .await
    .unwrap();
    let binding = sources::context::install(&app).await.unwrap();
    let mut config = Config::demo();
    config.roles.truncate(1);
    config.roles[0].system_prompt = "ROLE_SECTION".into();
    config.roles[0].tools.clear();
    let role = config.roles[0].name.clone();
    let model = HttpModel::new(&HttpModelSettings {
        name: "loopback".into(),
        endpoint,
        model: "local-test".into(),
        api_key_env: None,
        timeouts: ModelTimeouts::default(),
    })
    .unwrap();
    let models: Models = BTreeMap::from([("loopback".into(), Rc::new(model) as Rc<dyn Model>)]);
    let tools = Tools::in_application(app.clone());
    let client = start_in_application(
        app.clone(),
        config,
        models,
        tools,
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    binding.bind(client.clone());
    let agent = client
        .command(Command::CreateAgent {
            name: "synthetic".into(),
            role: role.clone(),
            model: "loopback".into(),
            workspace: project.clone(),
        })
        .await
        .unwrap();
    let first_task = assign(&client, agent, "TASK_DATA_ONLY").await;
    // 触发并断言：首请求停在服务端，核对 system/role/task 的实际线上位置。
    let first = tokio::time::timeout(Duration::from_secs(15), requests.recv())
        .await
        .unwrap()
        .unwrap();
    let old_system = first["messages"][0]["content"].as_str().unwrap().to_owned();
    let fragments = [
        "Host:",
        "GLOBAL_OLD",
        "PROJECT_RULE",
        "ROLE_SECTION",
        "PROJECT_APPEND",
    ];
    let positions = fragments.map(|f| old_system.find(f).unwrap());
    assert!(positions.windows(2).all(|p| p[0] < p[1]));
    assert!(!old_system.contains("TASK_DATA_ONLY"));
    assert!(!old_system.contains("GLOBAL_APPEND_SHADOWED"));
    assert!(
        first["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("TASK_DATA_ONLY")
    );
    let scope = app
        .scope("source_test", vec!["app.sources/v1".into()])
        .await
        .unwrap();
    let sources = sources::service::SourceServiceClient::new(
        scope.require("app.sources/v1").await.unwrap(),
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
    let old_snapshot = completed(&client, first_task).await;
    let old_run = old_snapshot
        .runs
        .values()
        .find(|run| run.task == first_task)
        .unwrap();
    assert_eq!(old_run.requests[0].system_prompt, old_system);
    let second_task = assign(&client, agent, "SECOND_DATA").await;
    let second = requests.recv().await.unwrap();
    let new_system = second["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(new_system.contains("GLOBAL_NEW"));
    assert!(!new_system.contains("GLOBAL_OLD"));
    assert!(new_system.contains("generation=2"));
    completed(&client, second_task).await;
    // 失败重载不能把已读成功的全局文件半发布。
    write(&global.join("AGENTS.md"), "NOT_PUBLISHED");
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
    let third_task = assign(&client, agent, "THIRD_DATA").await;
    let third = requests.recv().await.unwrap();
    assert_eq!(
        third["messages"][0]["content"].as_str().unwrap(),
        new_system
    );
    let final_snapshot = completed(&client, third_task).await;
    assert_eq!(
        final_snapshot
            .runs
            .values()
            .find(|r| r.task == first_task)
            .unwrap()
            .requests[0]
            .system_prompt,
        old_system
    );
    let other = temp.path().join("other-worktree");
    // 断言：另一工作树只收到全局规则，不继承已批准项目的正文或信任。
    fs::create_dir_all(other.join(".jj")).unwrap();
    write(&other.join("AGENTS.md"), "OTHER_UNTRUSTED_PROJECT");
    let other_agent = client
        .command(Command::CreateAgent {
            name: "other".into(),
            role,
            model: "loopback".into(),
            workspace: other,
        })
        .await
        .unwrap();
    let fourth_task = assign(&client, other_agent, "OTHER_TASK_DATA").await;
    let fourth = requests.recv().await.unwrap();
    let other_system = fourth["messages"][0]["content"].as_str().unwrap();
    assert!(other_system.contains("GLOBAL_NEW"));
    assert!(other_system.contains("GLOBAL_APPEND_SHADOWED"));
    assert!(!other_system.contains("NOT_PUBLISHED"));
    assert!(!other_system.contains("PROJECT_RULE"));
    assert!(!other_system.contains("OTHER_UNTRUSTED_PROJECT"));
    completed(&client, fourth_task).await;
    // 回收：先关闭短 Scope，再等待应用组件和本地服务全部退出。
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
    server.await.unwrap();
}
