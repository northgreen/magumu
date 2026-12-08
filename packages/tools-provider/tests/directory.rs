//! 真实受管调用验证代次、Schema、授权及文件补丁基准。
use composition_compat::{
    Data,
    portable::{CallContext, ServiceRef},
};
use composition_host::Application;
use magumu_agent::{Control, ExecutionId, InvocationId, Signal};
use magumu_tools_provider::Error;
use magumu_tools_provider::capabilities::{
    Authorization, Capabilities, ExecutorClient, Invocation, Progress,
};
use magumu_tools_provider::resources::Accounting;
use magumu_tools_provider::runtime::{
    AttachmentStore, Directory, WorkspaceProvider,
};
use proptest::prelude::*;
use serde_json::json;
use std::{cell::Cell, rc::Rc};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn patch_checks_schema_live_authority_and_exact_generation(
        text in "[a-zA-Z0-9 \n]{0,200}", name in "[a-z]{1,16}",
    ) {
        let root = tempfile::tempdir().unwrap();
        let attachments = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("directory.test", vec![]).await.unwrap();
            let ctx = CallContext::local(owner.context(), owner.context(),
                app.executor());
            let directory = Directory::default();
            let registrations = directory.builtins(AttachmentStore::new(
                attachments.path().into())).unwrap();
            let spec = directory.snapshot().into_iter()
                .find(|spec| spec.name == "fs.patch").unwrap();
            let executor = ExecutorClient::new(ctx.publish(Rc::new(
                directory.executor())).unwrap(), ctx.clone()).unwrap();
            let allowed = Rc::new(Cell::new(true));
            let permission = allowed.clone();
            let authorization = Authorization(Rc::new(move |_, _| {
                let allowed = permission.get();
                Box::pin(async move { Ok(if allowed { Ok(()) } else {
                    Err(Error::PermissionDenied("revoked".into()))
                }) })
            }));
            let progress = Progress(Rc::new(|_, _| {
                Box::pin(async { Ok(Ok(())) })
            }));
            let spawned = Rc::new(Cell::new(0));
            let finished = Rc::new(Cell::new(0));
            let child_count = spawned.clone();
            let finish_count = finished.clone();
            let accounting = Accounting {
                child: Rc::new(move |_, _| {
                    child_count.set(child_count.get() + 1);
                    Box::pin(async { Ok(Ok(())) })
                }),
                finish: Rc::new(move |_, _| {
                    finish_count.set(finish_count.get() + 1);
                    Box::pin(async { Ok(Ok(())) })
                }),
            };
            let workspace = WorkspaceProvider::default();
            let caps = Capabilities {
                workspace: ServiceRef::new(ctx.publish(Rc::new(
                    workspace.bind(root.path().into()))).unwrap()).unwrap(),
                authorization: ServiceRef::new(ctx.publish(Rc::new(
                    authorization)).unwrap()).unwrap(),
                progress: ServiceRef::new(ctx.publish(Rc::new(progress))
                    .unwrap()).unwrap(),
                resources: ServiceRef::new(ctx.publish(Rc::new(accounting))
                    .unwrap()).unwrap(),
                control: Control { signal: ServiceRef::new(ctx.publish(
                    Rc::new(Signal::default())).unwrap()).unwrap() },
            };
            let mut invocation = Invocation {
                execution: ExecutionId(name.clone()),
                invocation: InvocationId(format!("{name}-call")),
                name: spec.name, generation: spec.generation,
                arguments: Data::from_json(json!({"path": name,
                    "expected": "", "replacement": text})).unwrap(),
            };
            executor.execute(invocation.clone(), caps.clone())
                .await.unwrap().unwrap();
            assert_eq!(std::fs::read_to_string(root.path().join(&name))
                .unwrap(), text);
            allowed.set(false);
            assert!(matches!(executor.execute(invocation.clone(), caps.clone())
                .await.unwrap(), Err(Error::PermissionDenied(_))));
            allowed.set(true);
            if !text.is_empty() {
                let repeated = executor.execute(invocation.clone(),
                    caps.clone());
                assert!(matches!(repeated
                    .await.unwrap(), Err(Error::Conflict { .. })));
            }
            invocation.arguments = Data::from_json(json!({"path": name}))
                .unwrap();
            assert!(matches!(executor.execute(invocation.clone(), caps.clone())
                .await.unwrap(), Err(Error::InvalidArguments(_))));
            #[cfg(unix)]
            {
                let process = directory.snapshot().into_iter()
                    .find(|spec| spec.name == "process.exec").unwrap();
                let call = Invocation {
                    execution: ExecutionId(name.clone()),
                    invocation: InvocationId(format!("{name}-process")),
                    name: process.name, generation: process.generation,
                    arguments: Data::from_json(json!({
                        "program": "sh", "args": ["-c",
                            "printf '%s' \"$1\"", "tool-test", name]
                    })).unwrap(),
                };
                let output = executor.execute(call, caps.clone())
                    .await.unwrap().unwrap().value.into_json().unwrap();
                assert_eq!(output["stdout"], name);
                assert_eq!(spawned.get(), 1);
                assert_eq!(finished.get(), 1);
            }
            drop(registrations);
            assert!(matches!(executor.execute(invocation, caps).await.unwrap(),
                Err(Error::ToolUnavailable(_))));
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
