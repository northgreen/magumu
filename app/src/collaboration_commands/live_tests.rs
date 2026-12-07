//! 使用真实 core 装配验证命令委托、错误传播和 owner 撤销。
use super::*;
use composition_host::Component;
use std::{cell::RefCell, rc::Rc};

// 测试提供者沿正式接口装配，仅记录 UI 请求。
#[derive(Component)]
struct GroupFixture {
    #[input]
    calls: Rc<RefCell<Vec<Request>>>,
}

#[component_interface(namespace = "ui", name = "group_control", version = 1)]
impl GroupFixture {
    pub fn list(&self) -> composition_compat::Result<Result<()>> {
        self.calls.borrow_mut().push(Request::List);
        Ok(Ok(()))
    }

    pub fn create(&self) -> composition_compat::Result<Result<()>> {
        self.calls.borrow_mut().push(Request::Create);
        Ok(Ok(()))
    }

    pub fn open(&self, group: Id) -> composition_compat::Result<Result<()>> {
        self.calls.borrow_mut().push(Request::Open(group));
        Ok(Err(Error::InvalidArguments("fixture open".into())))
    }

    pub fn open_named(
        &self,
        name: String,
    ) -> composition_compat::Result<Result<()>> {
        self.calls.borrow_mut().push(Request::OpenNamed(name));
        Ok(Ok(()))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn managed_handler_delegates_names_and_preserves_error_types() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let calls = Rc::new(RefCell::new(vec![]));
            let provider = app
                .install::<GroupFixture>(GroupFixtureInputs {
                    calls: calls.clone(),
                })
                .await
                .unwrap();
            let scope = app
                .scope_root("group-test", vec!["ui.group_control/v1".into()])
                .await
                .unwrap();
            let groups = GroupControlClient::new(
                scope.require("ui.group_control/v1").await.unwrap(),
                scope.context(),
            )
            .unwrap();
            let handler = Handler { groups };
            let name = tempfile::tempdir()
                .unwrap()
                .path()
                .to_string_lossy()
                .into_owned();
            let named = format!(
                "/group {}",
                magumu_session_api::command_syntax::quote_value(&name).unwrap()
            );
            let invoke = |text: String| command_registry::Invocation {
                text,
                generation: 0,
                window: None,
                buffer: None,
                agent: None,
            };
            for text in ["/group".into(), "/group create".into(), named] {
                let result = handler.invoke(invoke(text)).await.unwrap();
                assert!(matches!(
                    result,
                    Ok(command_registry::Execution::Notice(_))
                ));
            }
            let id = std::process::id() as Id + 1;
            let result = handler
                .invoke(invoke(format!("/group {id}")))
                .await
                .unwrap();
            assert!(matches!(result, Err(Error::InvalidArguments(_))));
            assert_eq!(
                *calls.borrow(),
                vec![
                    Request::List,
                    Request::Create,
                    Request::OpenNamed(name),
                    Request::Open(id),
                ]
            );
            // 非法尾参在调用提供者前结束。
            assert!(
                handler
                    .invoke(invoke("/group create extra".into()))
                    .await
                    .unwrap()
                    .is_err()
            );
            assert_eq!(calls.borrow().len(), 4);
            scope.close().await.unwrap();
            assert!(handler.invoke(invoke("/group".into())).await.is_err());
            provider.retire().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
