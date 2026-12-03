//! 仅在隔离显示服务器中显式运行，不改用户剪贴板
use magumu_orchestration::AttachmentStore;
use magumu_tui::clipboard::ClipboardBackend;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
#[path = "../../test-support/tool_provider.rs"]
mod tool_provider;

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([3, 4, 5, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}
#[tokio::test]
#[ignore = "需要MAGUMU_ISOLATED_CLIPBOARD=wayland或x11及独立显示服务"]
async fn real_linux_clipboard_bytes_and_cancel() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let kind = std::env::var("MAGUMU_ISOLATED_CLIPBOARD").unwrap();
            let (program, args, backend): (&str, &[&str], _) =
                match kind.as_str() {
                    "wayland" => (
                        "wl-copy",
                        &["--foreground", "--type", "image/png"],
                        ClipboardBackend::Wayland,
                    ),
                    "x11" => (
                        "xclip",
                        &[
                            "-selection",
                            "clipboard",
                            "-t",
                            "image/png",
                            "-i",
                            "-quiet",
                        ],
                        ClipboardBackend::X11,
                    ),
                    _ => panic!("禁止在未声明隔离环境时改用户剪贴板"),
                };
            let bytes = png();
            let mut owner = tokio::process::Command::new(program)
                .args(args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            owner.stdin.take().unwrap().write_all(&bytes).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let directory = tempfile::tempdir().unwrap();
            let application = magumu_orchestration::Application::new();
            application.start().await.unwrap();
            tool_provider::install(&application, directory.path()).await;
            let store =
                AttachmentStore::new(directory.path().join("attachments"));
            store.attach(&application).unwrap();
            let image = backend
                .paste(store.clone(), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(store.read(&image).await.unwrap(), bytes);
            let cancel = CancellationToken::new();
            cancel.cancel();
            assert!(matches!(
                backend.paste(store, cancel).await,
                Err(magumu_orchestration::Error::Cancelled)
            ));
            owner.kill().await.unwrap();
            owner.wait().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
