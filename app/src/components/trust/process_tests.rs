//! 用真实进程验证锁内合并、同步撤权与重新批准不能复活旧句柄
use super::*;
use std::process::{Child, Command};

fn child(root: &Path, action: &str, name: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "components::trust::process_tests::trust_child_process",
            "--nocapture",
        ])
        .env("MAGUMU_TRUST_ROOT", root)
        .env("MAGUMU_TRUST_ACTION", action)
        .env("MAGUMU_TRUST_NAME", name)
        .spawn()
        .unwrap()
}

#[test]
fn trust_child_process() {
    let Some(root) = std::env::var_os("MAGUMU_TRUST_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let name = std::env::var("MAGUMU_TRUST_NAME").unwrap();
    let action = std::env::var("MAGUMU_TRUST_ACTION").unwrap();
    let mut store = TrustStore::open(root.join("trust.json")).unwrap();
    if action == "race" {
        std::fs::write(root.join(format!("ready-{name}")), "ready").unwrap();
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !root.join("go").exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    if action == "revoke" {
        store.revoke(&name).unwrap();
    } else {
        store
            .approve(&root.join(format!("{name}.json")), name)
            .unwrap();
    }
}

#[test]
fn persisted_grant_observes_another_process_revocation_without_reload_or_resurrection()
 {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let subject = root.join("one.json");
    std::fs::write(&subject, "{}").unwrap();
    let mut store = TrustStore::open(root.join("trust.json")).unwrap();
    store.approve(&subject, "one".into()).unwrap();
    let grant = store.grant(Some(&subject), "one").unwrap().unwrap();
    let delegate = grant.delegate().unwrap();
    assert!(child(root, "revoke", "one").wait().unwrap().success());
    assert_eq!(
        grant.check(),
        Err(composition_compat::Error::CapabilityRevoked)
    );
    assert_eq!(
        delegate.check(),
        Err(composition_compat::Error::CapabilityRevoked)
    );
    assert!(child(root, "approve", "one").wait().unwrap().success());
    assert_eq!(
        grant.check(),
        Err(composition_compat::Error::CapabilityRevoked)
    );
    assert!(
        store
            .grant(Some(&subject), "one")
            .unwrap()
            .unwrap()
            .check()
            .is_ok()
    );
}

#[test]
fn concurrent_process_approvals_merge_without_resurrecting_revoked_subject() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    for name in ["one", "two", "old"] {
        std::fs::write(root.join(format!("{name}.json")), "{}").unwrap();
    }
    let mut stale = TrustStore::open(root.join("trust.json")).unwrap();
    stale.approve(&root.join("old.json"), "old".into()).unwrap();
    let mut first = child(root, "race", "one");
    let mut second = child(root, "race", "two");
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !root.join("ready-one").exists() || !root.join("ready-two").exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // 两个子进程已持有旧内存快照，再由第三写者撤权
    TrustStore::open(root.join("trust.json"))
        .unwrap()
        .revoke("old")
        .unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("trust.lock"))
        .unwrap();
    lock.lock().unwrap();
    std::fs::write(root.join("go"), "go").unwrap();
    // 写者真实遇到持锁窗口，不能返回竞争错误或抢先替换信任库
    std::thread::sleep(std::time::Duration::from_millis(100));
    let first_early = first.try_wait().unwrap();
    let second_early = second.try_wait().unwrap();
    drop(lock);
    assert!(first_early.is_none(), "批准进程必须等待写锁");
    assert!(second_early.is_none(), "批准进程必须等待写锁");
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());
    for name in ["one", "two"] {
        assert!(
            stale
                .grant(Some(&root.join(format!("{name}.json"))), name)
                .unwrap()
                .is_some()
        );
    }
    assert!(
        stale
            .grant(Some(&root.join("old.json")), "old")
            .unwrap()
            .is_none()
    );
}

#[test]
fn old_or_invalid_trust_formats_fail_closed() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("trust.json");
    for source in [
        r#"{"version":1,"full_product":{}}"#,
        r#"{"version":2,"generation":0,"full_product":{"/tmp/test":{"name":"a","generation":1}}}"#,
        r#"{"version":2,"version":2,"generation":0,"full_product":{}}"#,
    ] {
        std::fs::write(&file, source).unwrap();
        assert!(TrustStore::open(file.clone()).is_err());
    }
    std::fs::write(&file, r#"{"version":1,"full_product":{}}"#).unwrap();
    assert!(matches!(
        TrustStore::open(file),
        Err(Error::Configuration(message)) if message.contains("version2")
    ));
}
