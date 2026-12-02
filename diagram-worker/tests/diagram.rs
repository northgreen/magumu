//! 真实隔离worker与core DTO调用；仅合成源码，不读取配置/用户数据或联网
use composition_host::Application;
use magumu_tui::diagram::{self, Failure, Generation, Options, Request};
use tokio_util::sync::CancellationToken;
use unicode_width::UnicodeWidthStr;

// 宿主worker槽位是进程级资源；独立场景互斥，场景内部仍走真实调度。
static HOST_WORKERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn request(source: &str, generation: u64) -> Request {
    Request {
        source: source.into(),
        generation,
        options: Options::default(),
    }
}
const MATRIX: &[(&str, &str, &str)] = &[
    (
        "compact",
        include_str!("fixtures/context_projection.mmd"),
        "固定两条：",
    ),
    ("TD", "flowchart TD\n A[Start] --> B[End]", "Start"),
    ("BT", "flowchart BT\n A[Start] --> B[End]", "Start"),
    ("LR", "flowchart LR\n A[Start] --> B[End]", "Start"),
    ("RL", "flowchart RL\n A[Start] --> B[End]", "Start"),
    ("sequence", "sequenceDiagram\n Alice->>Bob: Hello", "Alice"),
    (
        "class",
        "classDiagram\n Animal <|-- Duck\n Animal : +int age",
        "Animal",
    ),
    (
        "state",
        "stateDiagram-v2\n [*] --> Idle\n Idle --> Running",
        "Idle",
    ),
    (
        "ER",
        "erDiagram\n CUSTOMER ||--o{ ORDER : places",
        "CUSTOMER",
    ),
    (
        "gitGraph",
        "gitGraph\n commit\n branch feature\n checkout feature\n commit",
        "feature",
    ),
    ("mindmap", "mindmap\n root((Root))\n  One\n  Two", "Root"),
];
#[tokio::test]
async fn diagram_core_matrix_and_exact_graphemes() {
    let _workers = HOST_WORKERS.lock().await;
    tokio::task::LocalSet::new()
        .run_until(async {
            assert!(
                std::path::Path::new(env!(
                    "CARGO_BIN_EXE_magumu-diagram-worker"
                ))
                .exists()
            );
            // 生产查找也必须指向Cargo为本测试构建的worker，拒绝外部旧产物覆盖。
            assert!(std::env::var_os("MAGUMU_DIAGRAM_WORKER").is_none());
            let directory = std::env::current_exe().unwrap();
            let adjacent =
                directory.parent().unwrap().parent().unwrap().join(format!(
                    "magumu-diagram-worker{}",
                    std::env::consts::EXE_SUFFIX
                ));
            assert_eq!(
                adjacent.canonicalize().unwrap(),
                std::path::Path::new(env!(
                    "CARGO_BIN_EXE_magumu-diagram-worker"
                ))
                .canonicalize()
                .unwrap(),
            );
            let application = Application::new();
            application.start().await.unwrap();
            let parent = application
                .scope_root("diagram.owner", vec![])
                .await
                .unwrap();
            diagram::install(&application, &parent.context())
                .await
                .unwrap();
            let scope = application
                .scope_root("diagram.matrix", vec![diagram::INTERFACE.into()])
                .await
                .unwrap();
            let object = scope.require(diagram::INTERFACE).await.unwrap();
            let client =
                diagram::DiagramRendererClient::new(object, scope.context())
                    .unwrap();
            for (name, source, marker) in MATRIX {
                let now = std::time::Instant::now();
                let reply = client.render(request(source, 17)).await.unwrap();
                assert!(reply.failure.is_none(), "{name}: {reply:?}");
                assert_eq!(reply.generation, 17);
                assert!(
                    reply.rows.iter().any(|row| row.text.contains(marker)),
                    "{name}: missing label"
                );
                assert!(
                    reply.rows.iter().all(|row| row.group == "diagram.text")
                );
                eprintln!(
                    "{name}: {}x{} {:?}",
                    reply.columns,
                    reply.rows.len(),
                    now.elapsed()
                );
            }
            let repeated = client
                .render(request(
                    "flowchart LR\n 中文 --> 结束\n 中文 --> 旁路",
                    18,
                ))
                .await
                .unwrap();
            assert!(repeated.failure.is_none(), "{repeated:?}");
            let repeated_text = repeated
                .rows
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                repeated_text.matches("中文").count(),
                1,
                "同一Unicode节点不能因占位被复制"
            );
            let reply = client
                .render(request("flowchart LR\n A[中文] --> B[👩‍💻 é]", 18))
                .await
                .unwrap();
            assert!(reply.failure.is_none(), "{reply:?}");
            let text = reply
                .rows
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("中文")
                    || (text.contains('中') && text.contains('文'))
            );
            assert!(text.contains("👩‍💻"), "{text}");
            assert!(text.contains("é"), "{text}");
            assert_eq!(
                reply.columns as usize,
                reply.rows.iter().map(|row| row.text.width()).max().unwrap()
            );
            let cached = client
                .render(request("flowchart LR\n A[中文] --> B[👩‍💻 é]", 19))
                .await
                .unwrap();
            assert_eq!(cached.generation, 19);
            let mut timings = Vec::new();
            for generation in 100..200 {
                let now = std::time::Instant::now();
                let hit = client
                    .render(request(
                        "flowchart LR\n A[中文] --> B[👩‍💻 é]",
                        generation,
                    ))
                    .await
                    .unwrap();
                assert!(hit.failure.is_none());
                timings.push(now.elapsed().as_micros());
            }
            timings.sort_unstable();
            eprintln!(
                "diagram cached core call: P50={}us P95={}us",
                timings[50], timings[95]
            );
            assert_eq!(
                cached.rows.iter().map(|row| &row.text).collect::<Vec<_>>(),
                reply.rows.iter().map(|row| &row.text).collect::<Vec<_>>()
            );
            let source = "flowchart LR\n A[中文] --> B[👩‍💻 é]";
            let mut detail = request(source, 20);
            detail.options.source_detail = true;
            let detail = client.render(detail).await.unwrap();
            assert_eq!(
                detail
                    .rows
                    .iter()
                    .map(|row| row.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                source
            );
            scope.close().await.unwrap();
            parent.close().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn diagram_budgets_cancel_stale_and_safety() {
    let _workers = HOST_WORKERS.lock().await;
    let generation = Generation::default();
    let current = generation.next();
    for (source, expected) in [
        ("xychart-beta\n x-axis [a,b]", Failure::Unsupported),
        ("flowchart TD\n A[broken", Failure::InvalidSource),
        (
            "flowchart TD\n A-->B\n THIS IS INVALID !!!",
            Failure::InvalidSource,
        ),
        (
            "flowchart TD\n click A \"https://example.test\"",
            Failure::UnsafeSource,
        ),
        (
            "%%{init: {}}%%\nflowchart TD\n A-->B",
            Failure::UnsafeSource,
        ),
        ("flowchart TD\n A[\u{1b}[31m]", Failure::UnsafeSource),
    ] {
        let reply = diagram::prepare(
            request(source, current),
            generation.clone(),
            CancellationToken::new(),
        )
        .await;
        assert_eq!(reply.failure, Some(expected), "{reply:?}");
    }
    let source = format!("flowchart TD\n{}", "A-->B\n".repeat(100));
    let reply = diagram::prepare(
        request(&source, current),
        generation.clone(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(reply.failure, Some(Failure::ComplexityBudget));
    let mut tiny = request("flowchart TD\n A-->B", current);
    tiny.options.max_cells = 1;
    let reply =
        diagram::prepare(tiny, generation.clone(), CancellationToken::new())
            .await;
    assert_eq!(reply.failure, Some(Failure::GridBudget));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let reply = diagram::prepare(
        request("flowchart TD\n A-->B", current),
        generation.clone(),
        cancel,
    )
    .await;
    assert_eq!(reply.failure, Some(Failure::Cancelled));
    generation.next();
    let reply = diagram::prepare(
        request("flowchart TD\n A-->B", current),
        generation,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(reply.failure, Some(Failure::StaleGeneration));
}

#[tokio::test]
async fn verbose_wire_mapping_renders_with_default_host_budgets() {
    let _workers = HOST_WORKERS.lock().await;
    let generation = Generation::default();
    let current = generation.next();
    let source = include_str!("fixtures/wire_mapping.mmd");
    let reply = diagram::prepare(
        request(source, current),
        generation,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(reply.failure, None, "{reply:?}");
    let text = reply
        .rows
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for label in [
        "composition_compat",
        "composition_native",
        "Capability",
        "payload",
    ] {
        assert!(text.contains(label), "missing {label}: {text}");
    }
}
