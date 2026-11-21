//! 配额属于宿主，不属于实现语言；生成和压缩在同一个模型槽中排队
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, ObjectRef, TypedEffect, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};
pub const INTERFACE: &str = "agent.model_budget/v1";
fn contract() -> Contract {
    ModelBudget::contract()
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
struct ModelBudget {
    slots: Rc<RefCell<BTreeMap<String, Arc<tokio::sync::Semaphore>>>>,
    limit: usize,
}
#[component_interface(namespace = "agent", name = "model_budget", version = 1)]
impl ModelBudget {
    pub async fn acquire(
        &self,
        context: GuestContext,
        alias: String,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<String>> {
        if alias.is_empty() || alias.len() > 256 {
            return Err(foreign("无效模型配额身份"));
        }
        let observer = super::model::ModelObserverClient::new(observer.object, context)?;
        let semaphore = self
            .slots
            .borrow_mut()
            .entry(alias)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(self.limit)))
            .clone();
        let permit = tokio::select! {
            biased;
            _ = observer.cancelled() => Err(Error::Cancelled),
            permit = semaphore.acquire_owned() => permit.map_err(|_| Error::Interrupted),
        };
        match permit {
            Ok(permit) => {
                let output = serde_json::to_string(&Ok::<_, Error>(())).map_err(foreign)?;
                Ok(TypedEffect::new(
                    output,
                    Box::new(move |_| {
                        Box::pin(async move {
                            drop(permit);
                            Ok(())
                        })
                    }),
                ))
            }
            Err(error) => {
                let output = serde_json::to_string(&Err::<(), _>(error)).map_err(foreign)?;
                Ok(TypedEffect::read(output))
            }
        }
    }
}
pub async fn install(application: &Application, limit: usize) -> Result<()> {
    let slots = Rc::new(RefCell::new(BTreeMap::new()));
    application
        .provide(contract(), move |owner, executor| {
            let service = Rc::new(ModelBudget {
                slots: slots.clone(),
                limit,
            });
            Box::pin(async move { service.export(&executor, owner) })
        })
        .await
        .map_err(|error| Error::Protocol(format!("模型配额组件：{error}")))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn budget_keeps_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "model_budget".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "acquire".into(),
                Method {
                    arguments: vec![
                        Shape::String,
                        Shape::Object(InterfaceId {
                            namespace: "agent".into(),
                            name: "model_observer".into(),
                            major: 1,
                        }),
                    ],
                    output: Shape::String,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
