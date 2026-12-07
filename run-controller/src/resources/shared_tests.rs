//! 多工作区共享target的真实小文件去重及缓存行为。
use super::*;
use std::num::NonZeroU64;

#[tokio::test(flavor = "current_thread")]
async fn external_target_is_counted_once_across_workspaces_and_hardlinks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temporary = tempfile::tempdir().unwrap();
            let first = temporary.path().join("one");
            let second = temporary.path().join("two");
            let target = temporary.path().join("shared-target");
            for path in [&first, &second, &target] {
                std::fs::create_dir(path).unwrap();
            }
            std::fs::write(target.join("artifact"), vec![1_u8; 8192]).unwrap();
            std::fs::hard_link(target.join("artifact"), first.join("alias"))
                .unwrap();
            std::fs::hard_link(target.join("artifact"), second.join("alias"))
                .unwrap();
            let config = ResourceSettings {
                shared_roots: vec![target.clone(), target.clone()],
                filesystem_floor_bytes: NonZeroU64::new(1).unwrap(),
                ..Default::default()
            };
            let application = crate::Application::new();
            application.start().await.unwrap();
            install(&application, config).await.unwrap();
            let scope = application
                .scope("shared-test", vec![INTERFACE.into()])
                .await
                .unwrap();
            let object = scope.require(INTERFACE).await.unwrap();
            let budget =
                ResourceBudgetClient::new(object, scope.context()).unwrap();
            let make = |run, path: std::path::PathBuf| Owner {
                project: "shared".into(),
                workspace: path.into(),
                agent: run,
                task: run,
                run,
                lease: 1,
            };
            let one = budget.open(make(1, first)).await.unwrap().unwrap();
            let two = budget.open(make(2, second)).await.unwrap().unwrap();
            let one =
                ResourceScopeClient::new(one.object, scope.context()).unwrap();
            let two =
                ResourceScopeClient::new(two.object, scope.context()).unwrap();
            one.sample().await.unwrap();
            let status = one.status().await.unwrap().unwrap();
            assert_eq!(status.global_disk.logical_bytes, 8192);
            assert_eq!(
                status.global_baseline_bytes,
                status.global_disk.allocated_bytes
            );
            assert!(status.global_disk.allocated_bytes.unwrap() >= 8192);
            let sampled = status.global_disk.sampled_at_ms;
            for _ in 0..10 {
                two.sample().await.unwrap();
                assert_eq!(
                    two.status()
                        .await
                        .unwrap()
                        .unwrap()
                        .global_disk
                        .sampled_at_ms,
                    sampled
                );
            }
            one.release().await.unwrap().unwrap();
            two.release().await.unwrap().unwrap();
            assert_eq!(
                one.status()
                    .await
                    .unwrap()
                    .unwrap()
                    .global_disk
                    .logical_bytes,
                8192
            );
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
            assert_eq!(application.executor().live_endpoints(), 0);
        })
        .await;
}
