//! 同源配置能力协议；实现留在宿主，ABI只传结构化值与对象能力。
use composition_compat::{
    ComponentValue, Data, LocalFuture, PortableValue, Result,
    component_interface, portable::ServiceRef,
};
use std::rc::Rc;

/// 某次绑定的单段不可变配置，不包含全局配置或环境变量。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "configuration.snapshot", version = 1)]
pub struct ConfigurationSnapshot {
    /// 发布的定义身份。
    pub definition: String,
    /// 包含说明的Schema指纹。
    pub fingerprint: String,
    /// 原注册修订，不随同名替换改变。
    pub revision: u64,
    /// 本段配置的纯数据值。
    pub value: Data,
}

/// 本地读取适配器；Rust trait只在当前二进制内使用，不穿越ABI。
pub trait ReaderSource: 'static {
    /// 复核签发者和消费者代次后返回冻结快照。
    fn read(&self) -> LocalFuture<Result<ConfigurationSnapshot>>;
}

/// 单段读取能力；没有名称查询、枚举或写入方法。
pub struct ConfigurationReader {
    source: Rc<dyn ReaderSource>,
}
impl ConfigurationReader {
    /// 由可信适配器建立；不能用此构造器获取宿主的配置目录。
    pub fn new(source: impl ReaderSource) -> Self {
        Self {
            source: Rc::new(source),
        }
    }
}
#[component_interface(
    namespace = "configuration",
    name = "reader",
    version = 1,
    portable
)]
impl ConfigurationReader {
    /// 返回绑定时的快照；退役检查由原签发来源执行。
    pub async fn read(&self) -> Result<ConfigurationSnapshot> {
        self.source.read().await
    }
}

/// 宿主本地签发适配器；实现必须从受管调用中取得真实调用者。
pub trait BindingSource: 'static {
    /// 为本次真实消费者创建Reader，不能接收任意配置段名称。
    fn activate(&self) -> LocalFuture<Result<ServiceRef<ConfigurationReader>>>;
}

/// 固定一段配置的签发能力；获得它的工厂只能为自身激活绑定Reader。
pub struct ConfigurationBinder {
    source: Rc<dyn BindingSource>,
}
impl ConfigurationBinder {
    /// 封装本地签发实现；实际CoreOwner权威仍属于宿主。
    pub fn new(source: impl BindingSource) -> Self {
        Self {
            source: Rc::new(source),
        }
    }
}
#[component_interface(
    namespace = "configuration",
    name = "binder",
    version = 1,
    portable
)]
impl ConfigurationBinder {
    /// 使用本次真实调用者绑定，不接受namespace或消费者身份参数。
    pub async fn activate(&self) -> Result<ServiceRef<ConfigurationReader>> {
        self.source.activate().await
    }
}
