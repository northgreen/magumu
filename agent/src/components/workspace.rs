//! 工作区路径与互斥的应用级权威，所有工具共享同一锁实例
use crate::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, Object, ObjectRef, TypedEffect, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};
use tokio::sync::Mutex;
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn generated_workspace_matches_previous_wire_contract() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "workspace".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([
                (
                    "complete".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String],
                        output: Shape::String,
                    },
                ),
                (
                    "acquire".into(),
                    Method {
                        arguments: vec![
                            Shape::String,
                            Shape::Object(InterfaceId {
                                namespace: "agent".into(),
                                name: "cancellation".into(),
                                major: 1,
                            }),
                        ],
                        output: Shape::String,
                    },
                ),
                (
                    "resolve".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String, Shape::Bool],
                        output: Shape::String,
                    },
                ),
                (
                    "create".into(),
                    Method {
                        arguments: vec![Shape::String, Shape::String],
                        output: Shape::String,
                    },
                ),
            ]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
pub const INTERFACE: &str = "agent.workspace/v1";
pub fn contract() -> Contract {
    WorkspaceService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工作区组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
struct WorkspaceService {
    locks: Rc<RefCell<BTreeMap<PathBuf, Arc<Mutex<()>>>>>,
}
#[component_interface(namespace = "agent", name = "workspace", version = 1)]
impl WorkspaceService {
    pub async fn acquire(
        &self,
        context: GuestContext,
        root: String,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<TypedEffect<String>> {
        let root = match workspace_root(std::path::Path::new(&root)) {
            Ok(root) => root,
            Err(error) => return Ok(TypedEffect::read(encode(Err::<(), _>(error))?)),
        };
        let control = super::control::CancellationServiceClient::new(control.object, context)?;
        let lock = self.locks.borrow_mut().entry(root).or_default().clone();
        let guard = tokio::select! {
            biased;
            _ = control.wait() => return Ok(TypedEffect::read(encode(Err::<(), _>(Error::Cancelled))?)),
            guard = lock.lock_owned() => guard,
        };
        Ok(TypedEffect::new(
            "{\"Ok\":null}".into(),
            Box::new(move |_| {
                Box::pin(async move {
                    drop(guard);
                    Ok(())
                })
            }),
        ))
    }
    pub fn resolve(
        &self,
        root: String,
        path: String,
        writing: bool,
    ) -> composition_compat::Result<String> {
        encode(resolve(std::path::Path::new(&root), &path, writing))
    }
    pub async fn complete(
        &self,
        root: String,
        prefix: String,
    ) -> composition_compat::Result<String> {
        encode(complete_path(&root, &prefix).await)
    }
    pub async fn create(
        &self,
        root: String,
        destination: String,
    ) -> composition_compat::Result<String> {
        let output = async {
            let root = workspace_root(std::path::Path::new(&root))?;
            create_worktree(&root, std::path::Path::new(&destination)).await
        }
        .await;
        encode(output)
    }
}
fn encode<T: serde::Serialize>(output: Result<T>) -> composition_compat::Result<String> {
    serde_json::to_string(&output).map_err(foreign)
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("工作区契约不匹配".into()));
        }
        return Ok(());
    }
    let locks = Rc::new(RefCell::new(BTreeMap::<PathBuf, Arc<Mutex<()>>>::new()));
    application
        .provide(contract(), move |owner, executor| {
            let service = Rc::new(WorkspaceService {
                locks: locks.clone(),
            });
            Box::pin(async move { service.export(&executor, owner) })
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn resolve_tool(
    context: &ToolContext,
    path: String,
    writing: bool,
) -> Result<PathBuf> {
    let scope = super::tool::current_scope()
        .ok_or_else(|| Error::Protocol("文件工具缺少调用作用域".into()))?;
    let object = scope.require_object(INTERFACE).await.map_err(bridge)?;
    let client = WorkspaceServiceClient::new(object, scope).map_err(bridge)?;
    let output = client
        .resolve(
            context.workspace.to_string_lossy().into_owned(),
            path,
            writing,
        )
        .await
        .map_err(bridge)?;
    serde_json::from_str::<Result<PathBuf>>(&output).map_err(Error::from)?
}
async fn complete_path(root: &str, prefix: &str) -> Result<Option<String>> {
    let relative = std::path::Path::new(prefix);
    let parent = relative
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let path = resolve(std::path::Path::new(root), &parent.to_string_lossy(), false)?;
    let name = relative.file_name().unwrap_or_default().to_string_lossy();
    let mut entries = tokio::fs::read_dir(path).await?;
    let mut matches = vec![];
    let mut count = 0;
    while let Some(entry) = entries.next_entry().await? {
        count += 1;
        if count > 4096 {
            return Err(Error::Io("补全目录超过4096项".into()));
        }
        let value = entry.file_name().to_string_lossy().into_owned();
        if value.starts_with(name.as_ref()) {
            matches.push(value);
        }
    }
    matches.sort();
    Ok(matches
        .first()
        .map(|name| parent.join(name).to_string_lossy().into_owned()))
}
pub(crate) async fn acquire(context: &GuestContext, root: PathBuf, control: Object) -> Result<()> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client = WorkspaceServiceClient::new(object, context.clone()).map_err(bridge)?;
    let control = ObjectRef::new(control).map_err(bridge)?;
    let output = client
        .acquire(root.to_string_lossy().into_owned(), control)
        .await
        .map_err(bridge)?;
    serde_json::from_str::<Result<()>>(&output).map_err(Error::from)?
}
