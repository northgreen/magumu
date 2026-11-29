//! 协议字节仅证明本地编码与终端区域，不替代Kitty实机显示观察。
use super::*;
use ratatui::{Terminal, backend::TestBackend, layout::Rect};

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
    let entry = prepare_from_store(&store, &place, 1337, 4096, (10, 20), 4096).unwrap();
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
    assert!(prepare_from_store(&store, &place, 1, 4096, (10, 20), 4096).is_err());
    place.image.digest = "../../private".into();
    assert!(prepare_from_store(&store, &place, 1, 4096, (10, 20), 4096).is_err());
    let path = root.path().join("attachments").join(&original.image.digest);
    std::fs::write(&path, vec![0; original.image.bytes as usize]).unwrap();
    assert!(prepare_from_store(&store, &original, 1, 4096, (10, 20), 4096).is_err());
    std::fs::remove_file(path).unwrap();
    assert!(prepare_from_store(&store, &original, 1, 4096, (10, 20), 4096).is_err());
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
    let entry = prepare_from_store(&store, &place, 1337, 4096, (10, 20), 4096).unwrap();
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
