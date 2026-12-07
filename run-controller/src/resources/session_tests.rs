//! 共享进程出生身份、Run增量和已释放审计的回归。
use super::{process, sensor::ProcessObservation, session_ledger::Sessions};
use proptest::prelude::*;

proptest! {
    #[test]
    fn links_freeze_cpu_and_completion_at_release(
        first in 1_u64..100_000, next in 1_u64..100_000,
        birth in any::<u64>(), pid in 1_u32..u32::MAX,
    ) {
        let mut sessions = Sessions::default();
        sessions.associate("server", 1);
        sessions.child("server", process::ProcessRoot { pid, start: birth });
        sessions.publish("server", observation(first));
        sessions.release(1);
        sessions.publish("server", observation(first + next));
        sessions.associate("server", 2);
        sessions.publish("server", observation(first + next * 2));
        let mut one = observation(0);
        sessions.project(1, &mut one);
        prop_assert_eq!(one.child_tree_cpu_ms, Some(first));
        let mut two = observation(0);
        sessions.project(2, &mut two);
        prop_assert_eq!(two.child_tree_cpu_ms, Some(next));
        sessions.finish("server", pid, birth.wrapping_add(1), None);
        prop_assert_eq!(sessions.0["server"].children.len(), 1);
        sessions.finish("server", pid, birth, Some(first + next * 2));
        sessions.finish("server", pid, birth, Some(u64::MAX));
        prop_assert_eq!(sessions.0["server"].completed.len(), 1);
        prop_assert_eq!(sessions.0["server"].total(),
            Some(first + next * 2));
        sessions.child("server", process::ProcessRoot { pid, start: birth });
        prop_assert!(sessions.0["server"].children.is_empty());
        sessions.child("server", process::ProcessRoot {
            pid, start: birth.wrapping_add(1),
        });
        sessions.finish("server", pid, birth.wrapping_add(1), None);
        sessions.publish("server", observation(0));
        let mut frozen = observation(0);
        sessions.project(1, &mut frozen);
        prop_assert_eq!(frozen.child_tree_cpu_ms, Some(first));
        prop_assert!(frozen.child_cpu_complete);
    }
}

fn observation(cpu: u64) -> ProcessObservation {
    ProcessObservation {
        child_tree_cpu_ms: Some(cpu),
        child_cpu_complete: true,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn reused_pid_with_wrong_birth_has_no_owned_sample() {
    let mut child = tokio::process::Command::new("python3")
        .args(["-c", "import time; time.sleep(30)"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    let root = process::root(pid).unwrap();
    let valid = process::sample(std::slice::from_ref(&root));
    let wrong = process::sample(&[process::ProcessRoot {
        pid,
        start: root.start.wrapping_add(1),
    }]);
    // 所有断言前先完成真实回收，失败也保留清理。
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert!(valid.child_tree_cpu_ms.is_some());
    assert_eq!(wrong.child_tree_cpu_ms, None);
    assert_eq!(wrong.child_tree_rss_bytes, None);
}
