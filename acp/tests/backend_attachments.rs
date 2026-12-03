//! 自定义附件 owner 的图片必须经真实 Run 到达独立官方 SDK Agent。
#![cfg(unix)]
mod common;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;
use magumu_orchestration::*;
use std::{collections::BTreeMap, time::Duration};

#[tokio::test]
async fn external_sdk_reads_image_from_existing_attachment_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(30), scenario(None))
                .await
                .expect("外部图片 Run 应在限时内排空");
        })
        .await;
}

#[tokio::test]
async fn invalid_managed_images_fail_before_external_process_starts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for reason in ["缺失", "摘要", "大小"] {
                tokio::time::timeout(
                    Duration::from_secs(30),
                    scenario(Some(reason)),
                )
                .await
                .expect("无效图片 Run 应排空宿主与模块");
            }
        })
        .await;
}

async fn scenario(invalid: Option<&str>) {
    let root = tempfile::tempdir().unwrap();
    let attachment_root = root.path().join("private-attachments");
    let application = Application::new();
    tool_provider::install(&application, &attachment_root).await;
    application.start().await.unwrap();
    let store = AttachmentStore::new(attachment_root.join("attachments"));
    store.attach(&application).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(3, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    let image = store
        .import(&bytes, "自定义附件 owner".into())
        .await
        .unwrap();
    let path = store.root().join(&image.digest);
    module_capabilities::attachments::install(&application, store)
        .await
        .unwrap();
    let client = start_in_application(
        application.clone(),
        AgentSettings::demo(),
        BTreeMap::new(),
        Tools::in_application(application.clone()),
        Journal::memory(),
        Snapshot::default(),
    )
    .unwrap();
    client.snapshot().await.unwrap();
    let peer = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/sdk_peer");
    magumu_acp::backend::install_with_module(
        &application,
        &BTreeMap::from([(
            "image-peer".into(),
            external::ExternalAgent {
                program: peer,
                args: vec![
                    root.path().to_str().unwrap().into(),
                    "normal".into(),
                ],
                env: BTreeMap::new(),
            },
        )]),
        common::module(),
    )
    .await
    .unwrap();
    let agent = client
        .command(Command::CreateExternalAgent {
            name: "external-image".into(),
            role: "implementer".into(),
            backend: "image-peer".into(),
            workspace: root.path().into(),
        })
        .await
        .unwrap();
    // 保留有效引用描述，模拟存储损坏；Run 读取字节须保留业务错误。
    match invalid {
        Some("缺失") => std::fs::remove_file(&path).unwrap(),
        Some("摘要") => {
            let mut corrupt = bytes.clone();
            corrupt[0] ^= 1;
            std::fs::write(&path, corrupt).unwrap();
        }
        Some("大小") => {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(attachments::MAX_IMAGE_BYTES as u64 + 1)
                .unwrap();
        }
        None => {}
        Some(_) => unreachable!(),
    }
    let mut events = client.subscribe();
    let turn = client
        .command(Command::SendMessage {
            agent,
            text: "临时附件图片".into(),
            blocks: vec![ContentBlock::Image {
                image: image.clone(),
            }],
        })
        .await
        .unwrap();
    let snapshot = loop {
        let snapshot = client.snapshot().await.unwrap();
        if matches!(
            snapshot.execution(turn).unwrap().state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        ) {
            break snapshot;
        }
        events.recv().await.unwrap();
    };
    // 即使回归失败也先回收真实宿主和模块，再报告终态。
    client.shutdown().await.unwrap();
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
    assert_eq!(snapshot.runs.len(), 1);
    let run = snapshot.runs.values().next().unwrap();
    assert_eq!(run.subject, ExecutionSubject::ConversationTurn(turn));
    assert_eq!(snapshot.execution(turn).unwrap().attempts, vec![run.id]);
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.agents[&agent].current.is_none());
    if let Some(reason) = invalid {
        assert_eq!(snapshot.execution(turn).unwrap().state, TaskState::Failed);
        assert!(matches!(
            &run.error,
            Some(Error::InvalidArguments(message)) if message.contains(reason)
        ));
        assert!(!root.path().join("remote-pid").exists());
        assert!(!root.path().join("received").exists());
        return;
    }
    assert_eq!(
        snapshot.execution(turn).unwrap().state,
        TaskState::Completed,
        "runs={:?}",
        snapshot.runs,
    );
    assert!(run.text.contains("official-finished"));
    assert!(run.requests.is_empty());
    assert!(
        snapshot
            .resources
            .values()
            .all(|resource| resource.released)
    );
    let request: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.path().join("received")).unwrap(),
    )
    .unwrap();
    let images = request["prompt"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|block| block["type"] == "image")
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 1);
    assert_eq!(images[0]["mimeType"], "image/png");
    // 使用官方 SDK 的内容字段核验二进制，避免只判断 MIME。
    use agent_client_protocol::v1::schema::{
        ContentBlock as AcpBlock, PromptRequest,
    };
    let prompt: PromptRequest = serde_json::from_value(request).unwrap();
    let AcpBlock::Image(received) = &prompt.prompt[1] else {
        panic!("图片应紧跟宿主正文");
    };
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&received.data)
            .unwrap(),
        bytes,
    );
    let pid: i32 = std::fs::read_to_string(root.path().join("remote-pid"))
        .unwrap()
        .parse()
        .unwrap();
    // SAFETY: 信号 0 仅观察本测试持有的子进程是否已回收。
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}
