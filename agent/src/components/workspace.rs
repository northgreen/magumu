//! 工作区路径与互斥的应用级权威，所有工具共享同一锁实例
use crate::protocol::PathValue;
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
    fn generated_workspace_rejects_previous_wire_contract() {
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
        assert_ne!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
/// 应用级规范路径与工作区互斥服务的固定接口
pub const INTERFACE: &str = "agent.workspace/v2";
/// 返回类型化路径解析和锁回执契约
pub fn contract() -> Contract {
    WorkspaceService::contract()
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工作区组件调用失败：{error}"))
}
#[derive(composition_host::Component)]
struct WorkspaceService {
    #[input]
    locks: Rc<RefCell<BTreeMap<PathBuf, Arc<Mutex<()>>>>>,
}
#[component_interface(namespace = "agent", name = "workspace", version = 2)]
impl WorkspaceService {
    pub async fn acquire(
        &self,
        context: GuestContext,
        root: PathValue,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let root: PathBuf = root.try_into()?;
        let root = match workspace_root(&root) {
            Ok(root) => root,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let control = super::control::CancellationServiceClient::new(control.object, context)?;
        let lock = self.locks.borrow_mut().entry(root).or_default().clone();
        let guard = tokio::select! {
            biased;
            _ = control.wait() => return Ok(TypedEffect::read(Err(Error::Cancelled))),
            guard = lock.lock_owned() => guard,
        };
        Ok(TypedEffect::new(
            Ok(()),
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
        root: PathValue,
        path: String,
        writing: bool,
    ) -> composition_compat::Result<Result<PathValue>> {
        let root: PathBuf = root.try_into()?;
        Ok(resolve(&root, &path, writing).map(PathValue::from))
    }
    pub async fn complete(
        &self,
        root: PathValue,
        prefix: String,
    ) -> composition_compat::Result<Result<Option<String>>> {
        let root: PathBuf = root.try_into()?;
        Ok(complete_path(&root, &prefix).await)
    }
    pub async fn create(
        &self,
        root: PathValue,
        destination: PathValue,
    ) -> composition_compat::Result<Result<()>> {
        let root: PathBuf = root.try_into()?;
        let destination: PathBuf = destination.try_into()?;
        let output = async {
            let root = workspace_root(&root)?;
            create_worktree(&root, &destination).await
        }
        .await;
        Ok(output)
    }
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("工作区契约不匹配".into()));
        }
        return Ok(());
    }
    let locks = Rc::new(RefCell::new(BTreeMap::<PathBuf, Arc<Mutex<()>>>::new()));
    super::path_catalog::install(application).await?;
    application
        .install::<WorkspaceService>(WorkspaceServiceInputs { locks })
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
        .resolve(context.workspace.clone().into(), path, writing)
        .await
        .map_err(bridge)?;
    output?.try_into().map_err(bridge)
}
async fn complete_path(root: &std::path::Path, prefix: &str) -> Result<Option<String>> {
    let relative = std::path::Path::new(prefix);
    let parent = relative
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let parent_text = parent
        .to_str()
        .ok_or_else(|| Error::InvalidArguments("补全父路径不是UTF-8".into()))?;
    let path = resolve(root, parent_text, false)?;
    let name = relative
        .file_name()
        .unwrap_or_default()
        .to_str()
        .ok_or_else(|| Error::InvalidArguments("补全前缀不是UTF-8".into()))?;
    let mut entries = tokio::fs::read_dir(path).await?;
    let mut matches = vec![];
    let mut count = 0;
    while let Some(entry) = entries.next_entry().await? {
        count += 1;
        if count > 4096 {
            return Err(Error::Io("补全目录超过4096项".into()));
        }
        let value = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::InvalidOutput("补全目录项不是UTF-8".into()))?;
        if value.starts_with(name) {
            matches.push(value);
        }
    }
    matches.sort();
    matches
        .first()
        .map(|name| {
            parent
                .join(name)
                .into_os_string()
                .into_string()
                .map_err(|_| Error::InvalidOutput("补全路径不是UTF-8".into()))
        })
        .transpose()
}
pub(crate) async fn acquire(context: &GuestContext, root: PathBuf, control: Object) -> Result<()> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let client = WorkspaceServiceClient::new(object, context.clone()).map_err(bridge)?;
    let control = ObjectRef::new(control).map_err(bridge)?;
    client.acquire(root.into(), control).await.map_err(bridge)?
}
