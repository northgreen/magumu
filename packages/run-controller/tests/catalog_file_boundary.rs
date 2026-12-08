//! 离线目录读取先拒绝非普通文件，不能等待命名管道对端。
#[cfg(unix)]
#[test]
fn catalog_fifo_is_rejected_before_open_can_block() {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.fifo");
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: 路径在独占临时目录，只建立测试FIFO，不包含可执行代码。
    assert_eq!(unsafe { nix::libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let source = path.clone();
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        sender
            .send(magumu_run_controller::model_catalog::ModelCatalog::load(
                &source,
            ))
            .unwrap();
    });
    let result = receiver.recv_timeout(std::time::Duration::from_secs(2));
    if result.is_err() {
        // 原实现若阻塞，先释放线程再断言失败，避免测试自身泄漏等待线程。
        let _writer = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&path);
    }
    worker.join().unwrap();
    assert!(result.expect("目录文件检查不得等待FIFO写入者").is_err());
}
