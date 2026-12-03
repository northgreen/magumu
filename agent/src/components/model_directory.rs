//! 公开模型别名的只读目录；不从内部接口名称逆解别名，不含连接或凭据
use crate::{Application, Error, Result};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, component_interface,
};
use std::{cell::RefCell, rc::Rc};
/// 只读目录和受管元数据登记接口；登记不会装配或调用模型
pub const INTERFACE: &str = "agent.model_directory/v1";
/// 当前可发现模型及其真实提供者代次
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.model_directory.entry", version = 1)]
pub struct Entry {
    /// 正式登记的公开模型别名
    pub alias: String,
    /// 当前服务fiber身份
    pub fiber: String,
    /// 当前服务epoch
    pub epoch: u64,
}
#[derive(composition_host::Component)]
#[component(contracts=vec![ModelDirectory::contract(), ModelDirectoryControl::contract()],
    exports=export_directory)]
/// 模型元数据权威，与模型服务共用Application
pub struct ModelDirectory {
    #[input]
    application: Application,
    #[input]
    aliases: Rc<RefCell<Vec<String>>>,
}
#[component_interface(
    namespace = "agent",
    name = "model_directory",
    version = 1
)]
impl ModelDirectory {
    /// 只返回仍可发现的服务；退役立即从快照消失，同名替换改变epoch
    pub async fn snapshot(&self) -> composition_compat::Result<Vec<Entry>> {
        let aliases = self.aliases.borrow().iter().cloned().collect::<Vec<_>>();
        let mut entries = vec![];
        for alias in aliases {
            if let Some(owner) = self
                .application
                .provider(&super::model::interface(&alias))
                .await?
            {
                entries.push(Entry {
                    alias,
                    fiber: format!("{:?}", owner.fiber),
                    epoch: owner.epoch,
                });
            }
        }
        Ok(entries)
    }
}
struct ModelDirectoryControl {
    aliases: Rc<RefCell<Vec<String>>>,
}
#[component_interface(
    namespace = "agent",
    name = "model_directory_control",
    version = 2
)]
impl ModelDirectoryControl {
    /// 显式卸载移除顺序槽；同名重新发布追加到末尾。
    pub fn remove(&self, alias: String) -> composition_compat::Result<()> {
        self.aliases.borrow_mut().retain(|known| known != &alias);
        Ok(())
    }
    pub fn declare(&self, alias: String) -> composition_compat::Result<()> {
        if alias.is_empty()
            || alias.len() > 256
            || alias.chars().any(char::is_control)
            || (self.aliases.borrow().len() >= 1024
                && !self.aliases.borrow().contains(&alias))
        {
            return Err(composition_compat::Error::InvalidOperation(
                "模型目录别名无效或超限".into(),
            ));
        }
        if !self.aliases.borrow().contains(&alias) {
            self.aliases.borrow_mut().push(alias);
        }
        Ok(())
    }
}
fn export_directory(
    instance: Rc<ModelDirectory>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let control = Rc::new(ModelDirectoryControl {
        aliases: instance.aliases.clone(),
    });
    Ok(vec![
        instance.export(&executor, owner.clone())?,
        control.export(&executor, owner)?,
    ])
}
/// 幂等安装；调用在LocalSet执行，不创建第二个Runtime
pub async fn ensure(application: &Application) -> Result<()> {
    if application.interfaces().describe(INTERFACE).is_ok() {
        return Ok(());
    }
    application
        .install::<ModelDirectory>(ModelDirectoryInputs {
            application: application.clone(),
            aliases: Rc::new(RefCell::new(Vec::new())),
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
/// 将显式已知别名登记到应用目录；回执归应用根，临时查询 Scope 只读目录
pub async fn declare(application: &Application, alias: &str) -> Result<()> {
    change(application, alias, false).await
}
/// 管理器成功卸载后移除顺序槽；替换路径不调用此方法。
pub async fn remove(application: &Application, alias: &str) -> Result<()> {
    change(application, alias, true).await
}
async fn change(
    application: &Application,
    alias: &str,
    remove: bool,
) -> Result<()> {
    ensure(application).await?;
    let interface = "agent.model_directory_control/v2";
    let scope = application
        .scope("model.metadata", vec![interface.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(interface).await.map_err(bridge)?;
        let client = ModelDirectoryControlClient::new(object, scope.context())
            .map_err(bridge)?;
        if remove {
            client.remove(alias.to_owned()).await.map_err(bridge)
        } else {
            client.declare(alias.to_owned()).await.map_err(bridge)
        }
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and(cleanup)
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

/// 经 core 查询当前真实提供者；卸载项从可用快照立即移除。
pub async fn snapshot(application: &Application) -> Result<Vec<Entry>> {
    ensure(application).await?;
    let scope = application
        .scope("model.selection", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        ModelDirectoryClient::new(object, scope.context())
            .map_err(bridge)?
            .snapshot()
            .await
            .map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    match result {
        Ok(entries) => {
            cleanup?;
            Ok(entries)
        }
        Err(error) => Err(error),
    }
}
