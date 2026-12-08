//! 随机像素的真实编解码、去重、元数据核验及完整引用回收。
use composition_compat::{Bytes, portable::CallContext};
use composition_host::Application;
use magumu_agent::AttachmentReaderClient;
use magumu_tools_provider::attachments::{
    CollectorClient, TrustedImportClient,
};
use magumu_tools_provider::runtime::AttachmentStore;
use proptest::prelude::*;
use std::{io::Cursor, rc::Rc};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn content_address_roundtrip_rejects_forgery_and_preserves_live_refs(
        width in 1u32..32, height in 1u32..32,
        color in any::<[u8; 4]>(), label in "[a-z]{1,30}",
    ) {
        let image = image::RgbaImage::from_pixel(width, height,
            image::Rgba(color));
        let mut encoded = Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        let bytes = encoded.into_inner();
        let root = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("attachment.test", vec![]).await.unwrap();
            let ctx = CallContext::local(owner.context(), owner.context(),
                app.executor());
            let store = AttachmentStore::new(root.path().into());
            let importer = TrustedImportClient::new(
                ctx.publish(Rc::new(store.importer())).unwrap(),
                ctx.clone()).unwrap();
            let reader = AttachmentReaderClient::new(
                ctx.publish(Rc::new(store.reader())).unwrap(),
                ctx.clone()).unwrap();
            let collector = CollectorClient::new(
                ctx.publish(Rc::new(store.collector())).unwrap(),
                ctx.clone()).unwrap();
            let image = importer.import(Bytes(bytes.clone()), label)
                .await.unwrap().unwrap();
            assert_eq!((image.width, image.height), (width, height));
            assert_eq!(reader.read(image.clone()).await.unwrap().unwrap().0,
                bytes);
            let duplicate = importer.import(Bytes(bytes.clone()),
                "display-only".into()).await.unwrap().unwrap();
            assert_eq!(duplicate.digest, image.digest);
            assert_eq!(collector.collect_complete(vec![image.digest.clone()], 0)
                .await.unwrap().unwrap(), 0);
            let mut forged = image.clone();
            forged.width += 1;
            assert!(reader.read(forged).await.unwrap().is_err());
            let mut escaped = image.clone();
            escaped.digest = "../secret".into();
            assert!(reader.read(escaped).await.unwrap().is_err());
            assert!(importer.import(Bytes(vec![0; 128]), "invalid".into())
                .await.unwrap().is_err());
            assert_eq!(collector.collect_complete(vec![], 0)
                .await.unwrap().unwrap(), 1);
            assert!(reader.read(image).await.unwrap().is_err());
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
