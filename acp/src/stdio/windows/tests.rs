//! 在真实Windows匿名管道上验证完整拥有型端点随父关闭排空两个IO线程。
use super::*;
use magumu_acp_protocol::ByteTransport;
use std::{
    fs::File,
    os::windows::io::{FromRawHandle, RawHandle},
    time::Duration,
};
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreatePipe(
        read: *mut RawHandle,
        write: *mut RawHandle,
        security: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
}
fn pipe() -> (File, File) {
    let mut read = std::ptr::null_mut();
    let mut write = std::ptr::null_mut();
    // SAFETY: 将新句柄各自交给唯一File。
    unsafe {
        assert_ne!(
            CreatePipe(&mut read, &mut write, std::ptr::null(), 4096),
            0
        );
        (File::from_raw_handle(read), File::from_raw_handle(write))
    }
}
async fn parent_close(bytes: Vec<u8>) {
    let app = magumu_run_controller::Application::new();
    app.start().await.unwrap();
    let (read, input_peer) = pipe();
    let (output_peer, write) = pipe();
    let input = Worker::new(read).unwrap();
    let output = Worker::new(write).unwrap();
    let endpoint = owned(&app, input.clone(), output.clone());
    let exchange = async {
        loop {
            let packet = endpoint.exchange(bytes.clone()).await.unwrap();
            if packet.eof {
                break packet;
            }
        }
    };
    let close = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        app.shutdown().await.unwrap();
        endpoint.close().await.unwrap();
    };
    let (packet, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(exchange, close)
    })
    .await
    .unwrap();
    assert!(packet.eof);
    assert!(input.try_join().unwrap().is_ok());
    assert!(output.try_join().unwrap().is_ok());
    assert_eq!(app.executor().live_endpoints(), 0);
    drop((input_peer, output_peer));
}
#[tokio::test]
async fn windows_parent_close_joins_silent_input_worker() {
    tokio::task::LocalSet::new()
        .run_until(parent_close(vec![]))
        .await;
}
#[tokio::test]
async fn windows_parent_close_joins_blocked_output_worker() {
    tokio::task::LocalSet::new()
        .run_until(parent_close(vec![7; 65536]))
        .await;
}
