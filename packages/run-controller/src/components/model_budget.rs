//! 配额属于宿主，不属于实现语言；生成和压缩在同一个模型槽中排队
use crate::*;
use composition_compat::{
    GuestContext, ObjectRef, TypedEffect, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};
/// 每模型实际请求配额服务的固定接口身份
pub const INTERFACE: &str = "agent.model_budget/v2";
#[cfg(test)]
use composition_compat::{Contract, ExportObject};
#[cfg(test)]
fn contract() -> Contract {
    ModelBudget::contract()
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
#[derive(composition_host::Component)]
struct ModelBudget {
    #[input]
    slots: Rc<RefCell<BTreeMap<String, Arc<tokio::sync::Semaphore>>>>,
    #[input]
    limit: Option<usize>,
}
#[component_interface(namespace = "agent", name = "model_budget", version = 2)]
impl ModelBudget {
    pub async fn acquire(
        &self,
        context: GuestContext,
        alias: String,
        observer: ObjectRef<super::model::ModelObserver>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        if alias.is_empty() || alias.len() > 256 {
            return Err(foreign("无效模型配额身份"));
        }
        let Some(limit) = self.limit else {
            return Ok(TypedEffect::read(Ok(())));
        };
        let observer =
            super::model::ModelObserverClient::new(observer.object, context)?;
        let semaphore = self
            .slots
            .borrow_mut()
            .entry(alias)
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(limit)))
            .clone();
        let permit = tokio::select! {
            biased;
            _ = observer.cancelled() => Err(Error::Cancelled),
            permit = semaphore.acquire_owned() => permit.map_err(|_| Error::Interrupted),
        };
        match permit {
            Ok(permit) => Ok(TypedEffect::new(
                Ok(()),
                Box::new(move |_| {
                    Box::pin(async move {
                        drop(permit);
                        Ok(())
                    })
                }),
            )),
            Err(error) => Ok(TypedEffect::read(Err(error))),
        }
    }
}
/// 安装应用级每模型 limit 槽，供生成、摘要与独立客户端共同使用
///
/// 许可归短调用作用域，排队可取消；装配错误为 Protocol，不发起模型请求
pub async fn install(
    application: &Application,
    limit: Option<usize>,
) -> Result<()> {
    let slots = Rc::new(RefCell::new(BTreeMap::new()));
    application
        .install::<ModelBudget>(ModelBudgetInputs { slots, limit })
        .await
        .map_err(|error| Error::Protocol(format!("模型配额组件：{error}")))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn budget_rejects_previous_wire_contract() {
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
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
