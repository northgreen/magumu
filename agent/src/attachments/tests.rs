//! 附件解码、恢复、去重与显式回收
use super::*;
fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png).unwrap();
    bytes.into_inner()
}
#[tokio::test]
async fn text_read_keeps_utf8_bytes_and_original_one_mib_error() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("text.png");
    std::fs::write(&path, "文字内容").unwrap();
    assert_eq!(read_path(&path).await.unwrap(), "文字内容".as_bytes());
    std::fs::write(&path, vec![b'x'; 1_048_577]).unwrap();
    assert!(matches!(read_path(&path).await, Err(Error::Io(message))
        if message == "file exceeds 1MiB; use a bounded file adapter"));
}
#[test]
fn dedup_restart_missing_corrupt_and_gc_are_explicit() {
    let directory = tempfile::tempdir().unwrap();
    let store = AttachmentStore::new(directory.path().into());
    let image = store.import(&png(), "file.dat".into()).unwrap();
    let duplicate = store.import(&png(), "clipboard".into()).unwrap();
    assert_eq!(image.digest, duplicate.digest);
    assert_eq!(
        std::fs::read_dir(directory.path())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name().len() == 64)
            .count(),
        1
    );
    assert_eq!((image.width, image.height), (3, 2));
    let saved = serde_json::to_vec(&image).unwrap();
    let recovered: ImageRef = serde_json::from_slice(&saved).unwrap();
    assert_eq!(store.read(&recovered).unwrap(), png());
    let live = std::collections::BTreeSet::from([image.digest.clone()]);
    assert_eq!(store.collect(&live, std::time::Duration::ZERO).unwrap(), 0);
    std::fs::write(store.path(&image).unwrap(), b"corrupt").unwrap();
    assert!(store.read(&image).is_err());
    assert_eq!(
        store
            .collect(&Default::default(), std::time::Duration::ZERO)
            .unwrap(),
        1
    );
    assert!(store.read(&image).is_err());
}
#[test]
fn invalid_signature_oversize_and_forged_refs_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let store = AttachmentStore::new(directory.path().into());
    assert!(store.import(b"not image", "test".into()).is_err());
    let image = store.import(&png(), "test".into()).unwrap();
    let mut forged = image.clone();
    forged.digest = "../secret".into();
    assert!(store.read(&forged).is_err());
    forged = image.clone();
    forged.width += 1;
    assert!(store.read(&forged).is_err());
    let mut giant = png();
    giant.resize(MAX_IMAGE_BYTES + 1, 0);
    assert!(store.import(&giant, "test".into()).is_err());
    assert!(!is_image(b"a.png"));
    assert!(is_image(&png()));
}
/// 最小PNG头夹具；CRC正确，避免只因随机损坏而误报限额生效
fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
    bytes.extend(kind);
    bytes.extend(data);
    let mut crc = !0u32;
    for byte in &bytes[4..] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb88320
            } else {
                crc >> 1
            };
        }
    }
    bytes.extend((!crc).to_be_bytes());
    bytes
}
#[test]
fn oversized_pixel_header_and_animation_are_rejected_before_pixels() {
    let directory = tempfile::tempdir().unwrap();
    let store = AttachmentStore::new(directory.path().into());
    let original = png();
    let mut header = original[16..29].to_vec();
    header[..4].copy_from_slice(&8192u32.to_be_bytes());
    header[4..8].copy_from_slice(&4096u32.to_be_bytes());
    let mut giant = original[..8].to_vec();
    giant.extend(chunk(b"IHDR", &header));
    giant.extend(&original[33..]);
    assert!(store.import(&giant, "bomb".into()).is_err());
    let mut animation = original[..33].to_vec();
    animation.extend(chunk(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0]));
    animation.extend(&original[33..]);
    assert!(store.import(&animation, "animation".into()).is_err());
}
#[test]
fn image_budget_is_nonzero_and_metadata_does_not_carry_payload() {
    let directory = tempfile::tempdir().unwrap();
    let store = AttachmentStore::new(directory.path().into());
    let image = store.import(&png(), "test".into()).unwrap();
    let mut message = crate::Message::text("user", "图");
    message.blocks.push(ContentBlock::Image { image });
    assert_eq!(image_tokens(&[message.clone()]), 1024);
    let json = serde_json::to_string(&message).unwrap();
    assert!(!json.contains("base64"));
    validate_blocks(&message.blocks).unwrap();
}
