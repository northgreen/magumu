//! 业务图片预算与无载荷元数据验收。
use super::*;
use image::ImageFormat;
use std::io::Cursor;

use crate::test_tool_provider as tool_provider;

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png).unwrap();
    bytes.into_inner()
}
#[tokio::test]
async fn image_budget_is_nonzero_and_metadata_does_not_carry_payload() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let app = crate::Application::new();
            tool_provider::install(&app, directory.path()).await;
            app.start().await.unwrap();
            let store =
                AttachmentStore::new(directory.path().join("attachments"));
            store.attach(&app).unwrap();
            let image = store.import(&png(), "test".into()).await.unwrap();
            let saved = serde_json::to_vec(&image).unwrap();
            let recovered: ImageRef = serde_json::from_slice(&saved).unwrap();
            assert_eq!(store.read(&recovered).await.unwrap(), png());
            let mut message = crate::Message::text("user", "图");
            message.blocks.push(ContentBlock::Image { image });
            assert_eq!(image_tokens(&[message.clone()]), 1024);
            let json = serde_json::to_string(&message).unwrap();
            assert!(!json.contains("base64"));
            validate_blocks(&message.blocks).unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
