//! 每种格式通过真实slash入口产生用户数据，再由本地HTTP捕获最终请求。
use magumu::configuration::Config;
use magumu::sources::{
    self, InstructionLoader, InstructionStore, ProjectScope,
};
use magumu_document_formats::{Formats, FormatsInputs};
use magumu_run_controller::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, command_registry as registry},
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, rc::Rc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};

fn document(
    format: &str,
    name: &str,
    desc: &str,
    disabled: bool,
    body: &str,
) -> String {
    let mut text = String::new();
    let fields = [
        ("name", name.to_owned()),
        ("description", desc.to_owned()),
        ("disable-model-invocation", disabled.to_string()),
    ];
    if ["md", "markdown", "mdown", "mkdn"].contains(&format) {
        text.push_str("---\n");
        for (key, value) in fields {
            text.push_str(&format!("{key}: {value}\n"));
        }
        text.push_str("---\n");
    } else {
        for (key, value) in fields {
            let field = match format {
                "org" => format!("#+{key}: {value}\n"),
                "textile" => format!("p({key}). {value}\n"),
                "rdoc" => format!("{key}:: {value}\n"),
                "creole" => format!("<<{key} {value}>>\n"),
                "wiki" | "mediawiki" => format!("<!-- {key}: {value} -->\n"),
                "pod" => format!("=for {key} {value}\n\n"),
                _ => format!(":{key}: {value}\n"),
            };
            text.push_str(&field);
        }
        if format == "pod" {
            text.push_str("=cut\n");
        }
    }
    format!("{text}\n{body}")
}
#[tokio::test(flavor = "current_thread")]
async fn all_formats_slash_to_http_preserve_user_text_and_metadata_visibility()
{
    tokio::task::LocalSet::new().run_until(exercise()).await;
}
async fn exercise() {
    let temporary = tempfile::tempdir().unwrap();
    let project = temporary.path().join("project");
    let global = temporary.path().join("global");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(&global).unwrap();
    let formats = [
        "md",
        "markdown",
        "mdown",
        "mkdn",
        "org",
        "textile",
        "rdoc",
        "creole",
        "wiki",
        "mediawiki",
        "rst",
        "asciidoc",
        "adoc",
        "asc",
        "pod",
    ];
    let mut fixtures = vec![];
    for (index, format) in formats.iter().enumerate() {
        let name = format!("format-{index}");
        let desc = format!(
            "用途{index}{}",
            char::from_u32(0x4e00 + index as u32).unwrap()
        );
        let body = format!(
            "原格式{format} λé {}\n@literal/file ${{user}}\n",
            char::from_u32(0x5200 + index as u32).unwrap()
        );
        let path = global.join(format!("skills/{index}/SKILL.{format}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, document(format, &name, &desc, index % 2 == 1, &body))
            .unwrap();
        fixtures.push((name, desc, body));
    }
    fs::write(
        global.join("AGENTS.org"),
        "#+TITLE: 全局\n\nGLOBAL_ORG_RAW\n",
    )
    .unwrap();
    fs::write(
        project.join("AGENTS.rst"),
        "项目规则\n========\nPROJECT_RST_RAW\n",
    )
    .unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let instance = app.install::<Formats>(FormatsInputs {}).await.unwrap();
    let reader = sources::reader::Reader::connect(&app).await.unwrap();
    let scope = ProjectScope::discover(&project, &project, true).unwrap();
    let store = InstructionStore::open_async(
        InstructionLoader {
            global: global.clone(),
            project: scope.clone(),
        },
        Some(reader.clone()),
    )
    .await
    .unwrap();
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
    let catalog = sources::skills::SkillCatalog::open_async(
        global,
        scope,
        Default::default(),
        false,
        Some(reader),
    )
    .await
    .unwrap();
    sources::skills::service::install(&app, catalog.clone())
        .await
        .unwrap();
    sources::context::install(&app).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (send, mut requests) = mpsc::channel(1);
    let server = tokio::task::spawn_local(async move {
        for _ in formats {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let start = loop {
                let mut block = [0u8; 4096];
                let count = stream.read(&mut block).await.unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&block[..count]);
                if let Some(end) =
                    bytes.windows(4).position(|b| b == b"\r\n\r\n")
                {
                    break end + 4;
                }
            };
            let length = String::from_utf8_lossy(&bytes[..start])
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            while bytes.len() < start + length {
                let mut block = [0u8; 4096];
                let count = stream.read(&mut block).await.unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&block[..count]);
            }
            send.send(
                serde_json::from_slice::<Value>(&bytes[start..start + length])
                    .unwrap(),
            )
            .await
            .unwrap();
            let response = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let mut config = Config::demo();
    config.roles.truncate(1);
    config.roles[0].name = "format-interactive".into();
    config.roles[0].tools.clear();
    let model = HttpModel::new(&HttpModelSettings {
        name: "loopback".into(),
        endpoint,
        model: "local".into(),
        api_key_env: None,
        api_key: None,
        timeouts: Default::default(),
    })
    .unwrap();
    let client = start_in_application(
        app.clone(),
        config.agent,
        BTreeMap::from([("loopback".into(), Rc::new(model) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .map(|started| started.client)
    .unwrap();
    let agent = client
        .command(Command::CreateAgent {
            name: "formats".into(),
            role: "format-interactive".into(),
            model: "loopback".into(),
            workspace: project.clone(),
        })
        .await
        .unwrap();
    let desktop = DesktopSession::mount(&client, Bindings::default())
        .await
        .unwrap();
    sources::skills::commands::install(
        &app,
        &desktop.owner_context(),
        client.clone(),
    )
    .await
    .unwrap();
    let caller = app
        .scope_root(
            "test.format-slash",
            vec![registry::INTERFACE.into(), "ui.command_control/v3".into()],
        )
        .await
        .unwrap();
    let directory = registry::CommandDirectoryClient::new(
        caller.require(registry::INTERFACE).await.unwrap(),
        caller.context(),
    )
    .unwrap();
    let control = registry::CommandControlClient::new(
        caller.require("ui.command_control/v3").await.unwrap(),
        caller.context(),
    )
    .unwrap();
    let commands = directory.snapshot().await.unwrap();
    for (index, (name, desc, body)) in fixtures.iter().enumerate() {
        let command_name = if index % 2 == 0 {
            "/skill".to_owned()
        } else {
            format!("/skill:{name}")
        };
        let command = commands.iter().find(|c| c.name == command_name).unwrap();
        let text = if index % 2 == 0 {
            format!("/skill use {name} -- @literal  λ")
        } else {
            format!("/skill:{name} @literal  λ")
        };
        let output = control
            .execute(registry::Invocation {
                text,
                generation: command.generation,
                agent: Some(agent),
                window: None,
                buffer: None,
            })
            .await
            .unwrap()
            .unwrap();
        let registry::Execution::UserText(expanded) = output else {
            panic!("slash must yield user data")
        };
        assert!(expanded.ends_with(body));
        assert!(expanded.contains("@literal  λ"));
        let turn = client
            .command(Command::SendMessage {
                agent,
                text: expanded.clone(),
                blocks: vec![],
            })
            .await
            .unwrap();
        let request =
            tokio::time::timeout(Duration::from_secs(15), requests.recv())
                .await
                .unwrap()
                .unwrap();
        let system = request["messages"][0]["content"].as_str().unwrap();
        assert!(
            system.contains("#+TITLE: 全局\n\nGLOBAL_ORG_RAW\n"),
            "unexpected fixture request: {system}"
        );
        assert!(system.contains("项目规则\n========\nPROJECT_RST_RAW\n"));
        assert_eq!(system.contains(desc), index % 2 == 0);
        assert!(!system.contains(body));
        assert!(request["messages"].as_array().unwrap().iter().any(
            |m| m["role"] == "user"
                && m["content"].as_str().is_some_and(|s| s.contains(&expanded))
        ));
        assert_eq!(
            request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| {
                    message["role"] == "user"
                        && message["content"].as_str()
                            == Some(expanded.as_str())
                })
                .unwrap()["content"]
                .as_str()
                .unwrap()
                .as_bytes(),
            expanded.as_bytes()
        );
        let mut events = client.subscribe();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let snapshot = client.snapshot().await.unwrap();
                match snapshot.turns[&turn].execution.state {
                    TaskState::Completed => break,
                    TaskState::Failed => {
                        panic!(
                            "HTTP turn failed: {:?}",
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
        .unwrap();
    }
    caller.close().await.unwrap();
    desktop.close().await.unwrap();
    client.shutdown().await.unwrap();
    instance.retire().await.unwrap();
    app.shutdown().await.unwrap();
    server.await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
#[path = "../../run-controller/tests/support/managed_http.rs"]
mod managed_http;
use managed_http::HttpModel;
