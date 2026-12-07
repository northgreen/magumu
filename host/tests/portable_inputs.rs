//! portable显式输入边界；宿主私有输入继续由原ComponentAssembly支持
use composition_compat::{
    Component, Error, ExportObject, Result, Value, component_interface,
    portable::{CallContext, Callback, assembly::PortableAssembly},
};
use composition_host::Application;

#[derive(Component)]
#[component(portable, input_name = "test.portable_inputs")]
struct Input {
    #[input]
    value: Value,
}
#[component_interface(
    namespace = "inputs",
    name = "check",
    version = 1,
    portable
)]
impl Input {
    pub fn ready(&self) -> Result<bool> {
        Ok(matches!(self.value, Value::Null))
    }
}
#[tokio::test]
async fn preparation_rejects_capability_inputs_and_mismatched_grants() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("input-test", Vec::new()).await.unwrap();
            let context = CallContext::local(
                scope.context(),
                scope.context(),
                app.executor(),
            );
            let callback = Callback::publish(&context, |_, value| {
                Box::pin(async move {
                    Ok(composition_compat::portable::CallEffect::read(value))
                })
            })
            .unwrap();
            let input = InputInputs {
                value: composition_compat::ComponentValue::into_value(callback)
                    .unwrap(),
            };
            assert!(matches!(
                Input::prepare_portable(input),
                Err(Error::InvalidDefinition(_))
            ));
            let prepared =
                Input::prepare_portable(InputInputs { value: Value::Null })
                    .unwrap();
            let object = context
                .publish(std::rc::Rc::new(Input { value: Value::Null }))
                .unwrap();
            assert!(matches!(
                prepared.activate(context.clone(), vec![Some(object)]).await,
                Err(Error::InvalidDefinition(_))
            ));
            let mut missing_method = Input::contract();
            missing_method.methods.get_mut("ready").unwrap().output =
                composition_compat::Shape::String;
            assert!(matches!(
                context.publish_at(
                    std::rc::Rc::new(Input { value: Value::Null }),
                    missing_method
                ),
                Err(Error::ContractMismatch(_))
            ));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
