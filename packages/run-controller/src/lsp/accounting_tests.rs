//! 两个真实Run复用服务器，跨释放持续采样并只核销真实reap。
use super::*;
use crate::resources::{
    self, Owner, ResourceBudgetClient, ResourceScopeClient,
};
use resources::session_processes::{
    self, SessionProcessesClient, SessionStatus,
};

async fn sampled(
    sessions: &SessionProcessesClient,
    owner: &str,
    minimum: u64,
) -> SessionStatus {
    deadline(async {
        loop {
            // status只读缓存；CPU增长直接证明应用监控仍在采样。
            let status = sessions.status(owner.into()).await.unwrap();
            if status.cpu_ms.is_some_and(|cpu| cpu > minimum) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

#[tokio::test]
async fn lsp_process_owner_outlives_runs_and_reaps_once() {
    local_case(async {
        let mut fixture = Fixture::new("accounting").await;
        resources::install(&fixture.application, Default::default())
            .await
            .unwrap();
        let scope = fixture
            .application
            .scope(
                "session-test",
                vec![
                    resources::INTERFACE.into(),
                    session_processes::INTERFACE.into(),
                ],
            )
            .await
            .unwrap();
        let budget = ResourceBudgetClient::new(
            scope.require(resources::INTERFACE).await.unwrap(),
            scope.context(),
        )
        .unwrap();
        let sessions = SessionProcessesClient::new(
            scope.require(session_processes::INTERFACE).await.unwrap(),
            scope.context(),
        )
        .unwrap();
        let owner = fixture
            .runtime
            .as_ref()
            .unwrap()
            .state
            .process_owner
            .clone();
        let claim = |run| Owner {
            project: "lsp-accounting".into(),
            workspace: fixture.root.path().to_path_buf().into(),
            agent: 1,
            task: run,
            run,
            lease: 1,
        };
        let first = budget.open(claim(1)).await.unwrap().unwrap();
        let first =
            ResourceScopeClient::new(first.object, scope.context()).unwrap();
        fixture.call("lsp.hover").await.unwrap();
        let live = sampled(&sessions, &owner, 100).await;
        assert_eq!(live.pids.len(), 1);
        let pid = live.pids[0] as u32;
        let birth = live.births[0];

        // 相同PID搭配错误出生身份既无法采样，亦无法核销。
        sessions
            .finish(owner.clone(), pid, birth.wrapping_add(1), Some(0))
            .await
            .unwrap();
        assert_eq!(
            sessions.status(owner.clone()).await.unwrap().pids,
            live.pids
        );

        let released = first.release().await.unwrap().unwrap();
        let frozen = released.process.child_tree_cpu_ms.unwrap();
        let idle = sampled(&sessions, &owner, frozen + 50).await;
        assert_eq!(idle.pids, live.pids);
        assert_eq!(
            first
                .status()
                .await
                .unwrap()
                .unwrap()
                .process
                .child_tree_cpu_ms,
            Some(frozen)
        );

        let second = budget.open(claim(2)).await.unwrap().unwrap();
        let second =
            ResourceScopeClient::new(second.object, scope.context()).unwrap();
        let mut context = fixture.context(CancellationToken::new());
        context.run = 2;
        context.task = 2;
        context.subject = crate::ExecutionSubject::ConversationTurn(2);
        fixture
            .tools
            .execute(&fixture.spec("lsp.hover"), context, arguments())
            .await
            .unwrap();
        let increment = second
            .status()
            .await
            .unwrap()
            .unwrap()
            .process
            .child_tree_cpu_ms
            .unwrap();
        let linked = sessions.status(owner.clone()).await.unwrap();
        assert_eq!(linked.associated_runs, vec![1, 2]);
        assert_eq!(linked.pids, live.pids);
        assert!(
            increment <= linked.cpu_ms.unwrap() - idle.cpu_ms.unwrap(),
            "新Run仅拥有基线后CPU"
        );
        assert_eq!(
            fixture
                .events()
                .await
                .iter()
                .filter(|event| event["method"] == "spawn")
                .count(),
            1
        );
        second.release().await.unwrap().unwrap();

        fixture.runtime.take().unwrap().close().await.unwrap();
        assert_reaped(pid);
        let done = sessions.status(owner.clone()).await.unwrap();
        assert!(done.pids.is_empty());
        assert_eq!(done.completed, 1);
        assert!(done.cpu_ms.unwrap() >= idle.cpu_ms.unwrap());
        sessions
            .finish(owner.clone(), pid, birth, Some(u64::MAX))
            .await
            .unwrap();
        let duplicate = sessions.status(owner).await.unwrap();
        assert_eq!(duplicate.cpu_ms, done.cpu_ms);
        assert_eq!(duplicate.completed, 1);
        assert_eq!(
            first
                .status()
                .await
                .unwrap()
                .unwrap()
                .process
                .child_tree_cpu_ms,
            Some(frozen)
        );
        scope.close().await.unwrap();
        fixture.application.shutdown().await.unwrap();
        assert_eq!(fixture.application.executor().live_endpoints(), 0);
    })
    .await;
}
