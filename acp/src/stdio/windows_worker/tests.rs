//! WinGNU/Wine及Windows平台的真实匿名管道、取消竞态与句柄回收测试。
use super::*;
use std::time::Instant;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreatePipe(
        read: *mut RawHandle,
        write: *mut RawHandle,
        security: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
    fn GetHandleInformation(handle: RawHandle, flags: *mut u32) -> i32;
}
fn pipe() -> (File, File) {
    let mut read = std::ptr::null_mut();
    let mut write = std::ptr::null_mut();
    // SAFETY: 两个新句柄各自转交一个File；匿名管道不继承。
    unsafe {
        assert_ne!(
            CreatePipe(&mut read, &mut write, std::ptr::null(), 4096),
            0
        );
        (File::from_raw_handle(read), File::from_raw_handle(write))
    }
}
fn begin(worker: &Worker, request: Request) {
    let mut cx = Context::from_waker(Waker::noop());
    assert!(worker.poll(&mut cx, || request).is_pending());
}
fn complete(worker: &Worker) -> io::Result<Completed> {
    let start = Instant::now();
    loop {
        let mut cx = Context::from_waker(Waker::noop());
        if let Poll::Ready(result) = worker.poll(&mut cx, || panic!("重复提交"))
        {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1));
    }
}
fn close(worker: &Worker) {
    worker.stop();
    let start = Instant::now();
    loop {
        worker.cancel().unwrap();
        if let Some(result) = worker.try_join() {
            result.unwrap();
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1));
    }
    assert!(worker.try_join().unwrap().is_ok());
}
fn assert_closed(handle: RawHandle) {
    let mut flags = 0;
    // SAFETY: 只观察历史句柄值，零表示该文件句柄已释放。
    assert_eq!(unsafe { GetHandleInformation(handle, &mut flags) }, 0);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(6));
}
#[test]
fn silent_read_cancel_joins_and_closes_owned_handle() {
    let (read, _peer) = pipe();
    let raw = read.as_raw_handle();
    let worker = Worker::new(read).unwrap();
    begin(&worker, Request::Read);
    thread::sleep(Duration::from_millis(20));
    close(&worker);
    assert_closed(raw);
}
#[test]
fn blocked_write_cancel_joins_and_closes_owned_handle() {
    let (_peer, write) = pipe();
    let raw = write.as_raw_handle();
    let worker = Worker::new(write).unwrap();
    begin(&worker, Request::Write(vec![7; 1024 * 1024]));
    thread::sleep(Duration::from_millis(20));
    close(&worker);
    assert_closed(raw);
}
#[test]
fn cancellation_covers_request_submission_races() {
    for _ in 0..64 {
        let (read, _peer) = pipe();
        let worker = Worker::new(read).unwrap();
        begin(&worker, Request::Read);
        close(&worker);
    }
}
#[test]
fn pipe_bytes_and_eof_have_real_completion_receipts() {
    let (read, mut peer) = pipe();
    let worker = Worker::new(read).unwrap();
    begin(&worker, Request::Read);
    peer.write_all(b"ACP-owned-bytes").unwrap();
    let Completed::Read(bytes) = complete(&worker).unwrap() else {
        panic!()
    };
    assert_eq!(bytes, b"ACP-owned-bytes");
    drop(peer);
    begin(&worker, Request::Read);
    let Completed::Read(bytes) = complete(&worker).unwrap() else {
        panic!()
    };
    assert!(bytes.is_empty());
    close(&worker);
}
#[test]
fn writes_report_actual_bytes_and_keep_original_peer_alive() {
    let (mut peer, write) = pipe();
    let worker = Worker::new(write).unwrap();
    begin(&worker, Request::Write(b"ACP-output".to_vec()));
    let Completed::Written(count) = complete(&worker).unwrap() else {
        panic!()
    };
    assert_eq!(count, 10);
    let mut bytes = [0; 10];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"ACP-output");
    close(&worker);
    let mut flags = 0;
    // SAFETY: peer is a live test-owned pipe handle and flags points to
    // writable storage; the call only reads handle information.
    assert_ne!(
        unsafe { GetHandleInformation(peer.as_raw_handle(), &mut flags) },
        0
    );
}
#[test]
fn standard_duplicates_preserve_process_standard_handles() {
    // SAFETY: GetStdHandle takes only a standard-device selector and returns
    // the process standard handle (possibly null), without dereferencing.
    let original = unsafe { GetStdHandle((-11_i32) as u32) };
    let worker = Worker::standard(false).unwrap();
    close(&worker);
    let mut flags = 0;
    // SAFETY: the standard handle is process-owned and flags points to
    // writable storage; GetHandleInformation only reads handle metadata.
    assert_ne!(unsafe { GetHandleInformation(original, &mut flags) }, 0);
}
