//! 暂停旧finish期间复用PID，新出生身份仍持有自己的核销权。
use super::*;

#[tokio::test]
async fn old_finish_preserves_reused_pid_until_its_own_finish() {
    let children = ChildBirths::default();
    children.borrow_mut().insert(17, 100);
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let (resume, resumed) = tokio::sync::oneshot::channel();
    let completed = Rc::new(RefCell::new(Vec::new()));
    let old_completed = completed.clone();
    let old = finish_registered(children.clone(), 17, |birth| async move {
        entered.send(birth).unwrap();
        resumed.await.unwrap();
        old_completed.borrow_mut().push(birth);
        Ok(())
    });
    let replacement = async {
        assert_eq!(waiting.await.unwrap(), 100);
        children.borrow_mut().insert(17, 200);
        resume.send(()).unwrap();
    };
    let (old, ()) =
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(old, replacement)
        })
        .await
        .expect("旧finish屏障超时");
    old.unwrap();
    assert_eq!(children.borrow().get(&17), Some(&200));
    let new_completed = completed.clone();
    finish_registered(children.clone(), 17, |birth| async move {
        new_completed.borrow_mut().push(birth);
        Ok(())
    })
    .await
    .unwrap();
    assert!(children.borrow().is_empty());
    finish_registered(children, 17, |_| async {
        Err(Error::Protocol("已核销身份再次进入finish".into()))
    })
    .await
    .unwrap();
    assert_eq!(*completed.borrow(), vec![100, 200]);
}
