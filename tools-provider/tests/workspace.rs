//! 临时目录的实际路径授权、符号链接边界和互斥回执。
use composition_compat::{portable::CallContext, portable::ServiceRef};
use composition_host::Application;
use magumu_agent::{Control, Signal};
use magumu_tools_provider::runtime::WorkspaceProvider;
use magumu_tools_provider::workspace::{WorkspaceClient, WorkspaceLeaseClient};
use magumu_tools_provider::{Error, FileFailure};
use proptest::prelude::*;
use std::rc::Rc;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn scoped_paths_and_release_preserve_the_same_root(name in "[a-z]{1,20}") {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(&name), name.as_bytes()).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("workspace.test", vec![]).await.unwrap();
            let ctx = CallContext::local(owner.context(), owner.context(),
                app.executor());
            let provider = WorkspaceProvider::default();
            let workspace = WorkspaceClient::new(ctx.publish(Rc::new(
                provider.bind(root.path().into()))).unwrap(),
                ctx.clone()).unwrap();
            let resolved: std::path::PathBuf = workspace.resolve(name.clone(),
                false).await.unwrap().unwrap().try_into().unwrap();
            assert_eq!(resolved, root.path().join(&name));
            let error = workspace.resolve(outside.path().to_string_lossy()
                .into_owned(), false).await.unwrap().unwrap_err();
            assert!(matches!(error, Error::FileAccess {
                reason: FileFailure::OutsideWorkspace, ..
            }));
            let signal = Rc::new(Signal::default());
            let control = Control { signal: ServiceRef::new(
                ctx.publish(signal.clone()).unwrap()).unwrap() };
            let acquired = workspace.acquire(control.clone()).await.unwrap();
            let lease = acquired.unwrap();
            let lease = WorkspaceLeaseClient::new(lease.object,
                ctx.clone()).unwrap();
            signal.cancel.cancel();
            assert!(matches!(workspace.acquire(control).await.unwrap(),
                Err(Error::Cancelled)));
            lease.release().await.unwrap();
            lease.release().await.unwrap();
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
