//! 附件只读能力保留元数据，并在边界核对编码字节数。
use composition_compat::Bytes;
use composition_compat::portable::CallContext;
use composition_host::Application;
use magumu_agent::content::ImageRef;
use magumu_agent::{AttachmentReader, AttachmentReaderClient, FailureKind};
use proptest::prelude::*;
use std::rc::Rc;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn reader_preserves_metadata_and_checks_byte_count(
        payload in prop::collection::vec(any::<u8>(), 1..256),
        digest in "[0-9a-f]{64}", source in ".{0,64}",
        width in 1u32..8192, height in 1u32..8192,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("attachments.test", vec![]).await.unwrap();
            let ctx = CallContext::local(owner.context(), owner.context(),
                app.executor());
            let image = ImageRef { digest, mime: "image/png".into(), width,
                height, bytes: payload.len() as u64,
                source: format!("/display-label/{source}") };
            let expected = image.clone();
            let bytes = payload.clone();
            let reader = AttachmentReader(Rc::new(move |_, metadata| {
                assert_eq!(metadata.digest, expected.digest);
                assert_eq!(metadata.mime, expected.mime);
                assert_eq!(metadata.width, expected.width);
                assert_eq!(metadata.height, expected.height);
                assert_eq!(metadata.source, expected.source);
                let bytes = bytes.clone();
                Box::pin(async move { Ok(Ok(Bytes(bytes))) })
            }));
            let object = ctx.publish(Rc::new(reader)).unwrap();
            let client = AttachmentReaderClient::new(object, ctx).unwrap();
            let output = client.read(image.clone()).await.unwrap().unwrap();
            assert_eq!(output.0, payload);
            let mut mismatch = image;
            mismatch.bytes += 1;
            let error = client.read(mismatch).await.unwrap().unwrap_err();
            assert_eq!(error.kind, FailureKind::Contract);
            assert_eq!(error.code, "attachment_bytes");
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
