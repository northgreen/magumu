//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::component_interface;

use crate::protocol::PathValue;
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 宿主显式授予的路径候选接口，普通扩展不自动获得此能力
pub const INTERFACE: &str = "agent.path_catalog/v1";
/// 目录读取请求；base解释保持调用命令原有语义
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.query", version = 1)]
pub struct Query {
    /// 真实路径基准，不从当前输入隐式猜测
    pub base: PathValue,
    /// 光标前的已解码路径
    pub prefix: String,
    /// 工作区附件必须禁止逃逸；cwd管理路径保留绝对路径语义
    pub confined: bool,
    /// 只提供目录
    pub directories: bool,
    /// 非目录的可选扩展名过滤
    pub extensions: Vec<String>,
}
/// 一个可插入的完整路径值，不携带文件正文
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.entry", version = 1)]
pub struct Entry {
    /// 保留用户所用相对/绝对路径形式，目录附分隔符
    pub value: String,
    /// 目录接受后不追加空格，允许继续补子项
    pub directory: bool,
}
/// 有界目录结果；截断时界面应提示缩小前缀
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.path_catalog.page", version = 1)]
pub struct Page {
    /// 最多100项且累计不超过64KiB
    pub entries: Vec<Entry>,
    /// 扫描遇到数量、字节或时间预算
    pub truncated: bool,
}

/// 宿主提供的PathCatalog真实操作。
pub trait PathCatalogBackend {
    /// 委托受管操作 list。
    fn list(
        &self,
        query: Query,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Page>>>;
}
/// 只持有后端委托的PathCatalog公开合同。
pub struct PathCatalog {
    backend: Rc<dyn PathCatalogBackend>,
}
impl PathCatalog {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn PathCatalogBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "path_catalog", version = 1)]
impl PathCatalog {
    /// 经真实后端执行 list。
    pub async fn list(
        &self,
        query: Query,
    ) -> composition_compat::Result<Result<Page>> {
        self.backend.list(query).await
    }
}
