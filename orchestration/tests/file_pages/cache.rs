use super::*;

#[tokio::test]
async fn indexed_reads_track_rewrites_truncation_replacement_and_ranges() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let path = harness.root.path().join("indexed");
            let seed = harness.root.path().to_string_lossy();
            let line = format!("{seed} 中e\u{301}👨‍👩‍👧‍👦\r\n");
            std::fs::write(&path, line.repeat(4000)).unwrap();
            for target in [3000, 3000, 3002, 2999, 3010] {
                let page = harness
                    .read(json!({"path":"indexed",
                "start_line":target,"end_line":target}))
                    .await;
                assert_eq!(page["text"], line);
                assert_eq!(page["start_line"], target);
            }
            let old = harness
                .read(json!({"path":"indexed",
            "start_line":3000,"limit":1}))
                .await;
            let changed = format!("{}短\n", seed);
            std::fs::write(&path, changed.repeat(4000)).unwrap();
            let new = harness
                .read(json!({"path":"indexed",
            "start_line":3000,"end_line":3000}))
                .await;
            assert_eq!(new["text"], changed);
            assert!(matches!(
                harness
                    .call(
                        "fs.read",
                        json!({
            "path":"indexed","cursor":old["next"]})
                    )
                    .await,
                Err(Error::SourceChanged { .. })
            ));
            std::fs::write(&path, changed.repeat(2)).unwrap();
            assert!(matches!(
                harness
                    .call(
                        "fs.read",
                        json!({
            "path":"indexed","start_line":3000})
                    )
                    .await,
                Err(Error::InvalidArguments(_))
            ));
            let replacement = harness.root.path().join("replacement");
            std::fs::write(&replacement, line.repeat(4000)).unwrap();
            std::fs::rename(&replacement, &path).unwrap();
            let reads = (0..4).map(|_| {
                harness.read(json!({"path":"indexed",
            "start_line":3000,"end_line":3000}))
            });
            for page in futures_util::future::join_all(reads).await {
                assert_eq!(page["text"], line);
            }
            harness.app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn cached_positions_still_require_request_authorization() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let content = format!("{}\n", harness.root.path().display());
            std::fs::write(
                harness.root.path().join("text"),
                content.repeat(2000),
            )
            .unwrap();
            harness.read(json!({"path":"text","start_line":1500})).await;
            let spec = harness
                .tools
                .snapshot()
                .into_iter()
                .find(|spec| spec.name == "fs.read")
                .unwrap();
            let checks = std::rc::Rc::new(std::cell::Cell::new(0));
            for denied in [false, false, true] {
                let count = checks.clone();
                let context = ToolContext {
                    subject: ExecutionSubject::Task(2),
                    agent: 1,
                    task: 2,
                    run: 3,
                    workspace: harness.root.path().to_path_buf(),
                    cancel: CancellationToken::new(),
                    progress: tokio::sync::mpsc::channel(1).0,
                };
                let result = harness
                    .tools
                    .execute_content_checked(
                        &spec,
                        context,
                        json!({"path":"text","start_line":1500}),
                        move || {
                            Box::pin(async move {
                                count.set(count.get() + 1);
                                if denied {
                                    return Err(Error::PermissionDenied(
                                        "撤权".into(),
                                    ));
                                }
                                Ok(())
                            })
                        },
                    )
                    .await;
                if denied {
                    assert!(matches!(result, Err(Error::PermissionDenied(_))));
                } else {
                    assert!(
                        result.unwrap().value["text"]
                            .as_str()
                            .unwrap()
                            .starts_with(&content)
                    );
                }
            }
            assert_eq!(checks.get(), 3);
            harness.app.shutdown().await.unwrap();
        })
        .await;
}
