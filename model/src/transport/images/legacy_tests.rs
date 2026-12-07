//! Chat/Responses图片边缘与纯文字模型拒绝
use super::*;
fn image() -> (tempfile::TempDir, crate::AttachmentStore, crate::ImageRef) {
    let directory = tempfile::tempdir().unwrap();
    let store = crate::AttachmentStore::new(directory.path().into());
    let pixels =
        image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let image = store.import(&bytes.into_inner(), "test".into()).unwrap();
    (directory, store, image)
}
fn model(store: crate::AttachmentStore) -> HttpModel {
    HttpModel::new(&crate::HttpModelSettings {
        name: "local".into(),
        model: "vision".into(),
        api_key_env: None,
        api_key: None,
        endpoint: "http://127.0.0.1:1/responses".into(),
        timeouts: Default::default(),
    })
    .unwrap()
    .with_attachment_store(store)
}
#[test]
fn tool_batch_images_follow_all_tool_results_and_preserve_call_pairs() {
    let (_directory, store, image) = image();
    let model = model(store).with_image_input(true);
    let mut first = Message::text("tool", "image result");
    first.call_id = Some("a".into());
    first.blocks.push(ContentBlock::Image { image });
    let mut second = Message::text("tool", "text result");
    second.call_id = Some("b".into());
    let wire = model.chat_messages(&[first, second]).unwrap();
    assert_eq!(wire[0]["role"], "tool");
    assert_eq!(wire[1]["role"], "tool");
    assert_eq!(wire[2]["role"], "user");
    assert_eq!(wire[0]["tool_call_id"], "a");
    assert!(
        wire[2]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
}
#[test]
fn unknown_model_rejects_image_and_missing_attachment_is_not_dropped() {
    let (directory, store, image) = image();
    let model = model(store);
    let mut message = Message::text("user", "image");
    message.blocks.push(ContentBlock::Image {
        image: image.clone(),
    });
    assert!(model.chat_messages(&[message.clone()]).is_err());
    let model = model.with_image_input(true);
    assert!(model.chat_messages(&[message.clone()]).is_ok());
    std::fs::remove_file(directory.path().join(image.digest)).unwrap();
    assert!(model.chat_messages(&[message]).is_err());
}
