//! 协议字节仅证明本地编码与终端区域，不替代Kitty实机显示观察。
use super::*;
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

#[tokio::test]
async fn terminal_freezes_disabled_and_custom_image_budget_before_preparing() {
    let (_root, store, mut place) = fixture();
    place.area = Rect::new(0, 0, 40, 10);
    let mut ui = crate::Ui::empty(magumu_orchestration::Snapshot::default());
    ui.image_store = Some(store);
    ui.image_settings = ImageSettings {
        protocol: ImageProtocol::Disabled,
        cache_bytes: 1024 * 1024,
        preview_pixels: 4096,
        ..Default::default()
    };
    let mut disabled = Graphics::for_ui(&ui);
    disabled.prepare(std::slice::from_ref(&place));
    assert!(!disabled.enabled);
    assert!(disabled.worker.is_none());
    assert!(disabled.cache.is_empty());

    ui.image_settings.protocol = ImageProtocol::Kitty;
    let mut limited = Graphics::for_ui(&ui);
    limited.cell = (10, 20);
    limited.prepare(std::slice::from_ref(&place));
    assert_eq!(limited.settings.preview_pixels, 4096);
    assert_eq!(limited.settings.cache_bytes, 1024 * 1024);
    assert!(limited.worker.is_none(), "真实估算超过自定义缓存预算");

    ui.image_settings.cache_bytes = 4 * 1024 * 1024;
    let mut allowed = Graphics::for_ui(&ui);
    allowed.cell = (10, 20);
    allowed.prepare(std::slice::from_ref(&place));
    allowed
        .worker
        .take()
        .expect("足额预算允许后台准备")
        .await
        .unwrap();
    allowed.prepare(std::slice::from_ref(&place));
    assert!(matches!(allowed.cache.get(&Key::new(&place)), Some(Ok(_))));
    allowed.finish().await;
}

fn fixture() -> (tempfile::TempDir, AttachmentStore, Placement) {
    let root = tempfile::tempdir().unwrap();
    let store = AttachmentStore::new(root.path().join("attachments"));
    let image = image::DynamicImage::new_rgb8(20, 20);
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let image = store.import(bytes.get_ref(), "test".into()).unwrap();
    (
        root,
        store,
        Placement {
            image,
            area: Rect::new(3, 2, 4, 3),
        },
    )
}

#[test]
fn kitty_transmits_once_and_stays_within_reserved_cells() {
    let (_root, store, place) = fixture();
    let entry =
        prepare_from_store(&store, &place, 1337, 4096, (10, 20), 4096).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(12, 8)).unwrap();
    terminal
        .draw(|frame| {
            frame.render_widget(Image::new(&entry.protocol), place.area);
        })
        .unwrap();
    let cells = terminal.backend().buffer();
    assert!(cells[(3, 2)].symbol().contains("\x1b_G"));
    assert!(cells[(3, 2)].symbol().contains("i=1337"));
    for y in 0..8 {
        for x in 0..12 {
            if !place.area.contains((x, y).into()) {
                assert_eq!(cells[(x, y)].symbol(), " ");
            }
        }
    }
    terminal
        .draw(|frame| {
            frame.render_widget(Image::new(&entry.protocol), place.area);
        })
        .unwrap();
    assert!(
        !terminal.backend().buffer()[(3, 2)]
            .symbol()
            .contains("\x1b_G")
    );
}

#[test]
fn invalid_reference_and_missing_or_corrupt_bytes_are_display_failures() {
    let (root, store, mut place) = fixture();
    let original = place.clone();
    place.image.width += 1;
    assert!(
        prepare_from_store(&store, &place, 1, 4096, (10, 20), 4096).is_err()
    );
    place.image.digest = "../../private".into();
    assert!(
        prepare_from_store(&store, &place, 1, 4096, (10, 20), 4096).is_err()
    );
    let path = root.path().join("attachments").join(&original.image.digest);
    std::fs::write(&path, vec![0; original.image.bytes as usize]).unwrap();
    assert!(
        prepare_from_store(&store, &original, 1, 4096, (10, 20), 4096).is_err()
    );
    std::fs::remove_file(path).unwrap();
    assert!(
        prepare_from_store(&store, &original, 1, 4096, (10, 20), 4096).is_err()
    );
}

#[test]
fn extreme_terminal_geometry_cannot_overflow_cache_accounting() {
    let (_root, _store, mut place) = fixture();
    place.area.width = u16::MAX;
    place.area.height = u16::MAX;
    assert_eq!(estimate(&place, (u16::MAX, u16::MAX)), usize::MAX);
}

#[tokio::test]
async fn hidden_cache_reuses_protocol_and_eviction_deletes_only_owned_id() {
    let (_root, store, place) = fixture();
    let mut graphics = Graphics::new(ImageSettings {
        protocol: ImageProtocol::Kitty,
        ..Default::default()
    });
    let key = Key::new(&place);
    let entry =
        prepare_from_store(&store, &place, 1337, 4096, (10, 20), 4096).unwrap();
    graphics.live_ids.push(1337);
    OWNED.with(|owned| owned.borrow_mut().insert(1337));
    graphics.cache.insert(key, Ok(entry));
    let mut output = Vec::new();
    graphics.prune(&[], &mut output);
    assert_eq!(graphics.cache.len(), 1);
    assert!(output.is_empty());
    graphics.settings.cache_bytes = 1;
    graphics.prune(&[], &mut output);
    assert!(graphics.cache.is_empty());
    assert_eq!(output, b"\x1b_Ga=d,d=I,i=1337,q=2;\x1b\\");
    assert!(graphics.live_ids.is_empty());
}

/// 满队列保留上一批，当前线程的发送只有关闭接收端才能结束。
#[tokio::test]
async fn finish_releases_a_worker_sending_into_a_full_queue() {
    let mut graphics = Graphics::new(ImageSettings::default());
    graphics.sender.try_send(Vec::new()).unwrap();
    assert_eq!(graphics.sender.capacity(), 0);
    let sender = graphics.sender.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (exited, done) = tokio::sync::oneshot::channel();
    graphics.worker = Some(tokio::task::spawn_blocking(move || {
        started.send(()).unwrap();
        let rejected = sender.blocking_send(Vec::new()).is_err();
        exited.send(rejected).unwrap();
    }));
    ready.await.unwrap();

    let deadline = std::time::Duration::from_secs(2);
    let result = tokio::time::timeout(deadline, graphics.finish()).await;
    // 红例也释放真实线程，避免测试运行时退出反过来卡死。
    if result.is_err() {
        graphics.completed.close();
    }
    assert!(tokio::time::timeout(deadline, done).await.unwrap().unwrap());
    assert!(result.is_ok(), "finish waited on a full completion queue");
    assert!(graphics.worker.is_none());
    assert!(graphics.completed.is_empty());
    graphics.finish().await;
}
