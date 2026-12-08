//! 语言无关的值、契约和本地执行桥；生命周期及逆操作由core拥有
//!
//! 声明由Interfaces映射到唯一服务槽，Loader准备工厂，GuestContext受管调用。
//! 真实!Send对象留在LocalSet；跨边界仅传值和能力句柄，不隐式迁移业务状态
#![doc = include_str!("../README.md")]
#![doc = include_str!("../../compat-macros/README.md")]
#[cfg(doctest)]
mod portable_examples;
extern crate self as composition_compat;
pub mod assembly;
mod binding;
mod requirement;
pub use requirement::{Presence, Requirement};
mod containers;
mod contract;
mod descriptor;
pub use descriptor::ContractDescriptor;
mod convert;
mod data;
mod grant;
pub use binding::{ClientBinding, Dependency};
pub use data::{Bytes, Data};
pub use grant::CapabilityGrant;
mod admission;
mod executor;
mod executor_chain;
mod executor_ingress;
mod worker;
pub use worker::{DomainId, WorkerDomain, WorkerPool, WorkerSettings};
mod interface;
mod json;
mod kernel;
pub mod language;
pub mod path;
pub mod portable;
mod portable_value;
pub use json::{json_decode, json_encode};
pub use portable_value::PortableValue;
mod object;
pub use composition_compat_macros::{
    Component, ComponentValue, PortableValue, component_interface,
    native_interface,
};
pub use convert::{ComponentValue, ExportObject, ObjectRef, TypedEffect};
pub use kernel::Kernel;
mod resources;
mod value;
pub use contract::{Contract, InterfaceId, Method, Shape};
pub use object::Object;

pub use executor::{
    Effect, Endpoint, LocalDispatcher, LocalExecutor, LocalFuture, LocalUndo,
    active_context, in_context,
};
pub use interface::{Backend, Definition, GuestContext, Interfaces, Loader};
pub use resources::{StreamHandle, StreamSender, TaskHandle};
use std::fmt;
pub use value::{Value, ValueMap};

/// 兼容层结果，保留撤权、契约和内核错误的具体分类
pub type Result<T> = std::result::Result<T, Error>;
/// 本地执行及跨语言边界错误；结果失败不免除已有回执的清理责任
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// 发现已经提交，但后续清理失败，不能当作未提交重放
    Committed {
        /// 已提交的新实例身份
        instance: u64,
        /// 提交后故障说明
        detail: String,
    },
    /// 当前调用或原始能力的授权链已撤销
    CapabilityRevoked,
    /// 候选准备后修订发生变化
    RevisionConflict {
        /// 准备时修订
        expected: u64,
        /// 实际修订
        actual: u64,
    },
    /// 操作违反宿主管理边界
    InvalidOperation(String),
    /// 原生ABI返回的状态码
    NativeAbi(i32),
    /// 原生封包或调用协议非法
    NativeProtocol(String),
    /// 原生模块报告的远端业务错误
    NativeRemote(String),
    /// 不支持的ABI版本
    UnsupportedAbi(u32),
    /// 保留结构化内核错误
    Core(composition_core::Error),
    /// 本地执行器、通道或资源已关闭
    Closed,
    /// 工作入口及其等待者均已占满。
    Busy,
    /// 入口负载超过本域配置的字节预算。
    PayloadTooLarge,
    /// 定义引用了未注册后端
    UnknownBackend(String),
    /// 接口不在当前目录或没有对应描述
    UnknownInterface(String),
    /// 名称、字段或声明重复
    Duplicate(String),
    /// 组件、语言请求或装配定义非法
    InvalidDefinition(String),
    /// 协议值与预期Rust类别或范围不匹配
    ValueType(&'static str),
    /// 脚本执行错误
    Script(String),
    /// 本地任务发生panic
    Panicked(String),
    /// close时仍有在途、待执行或失败的逆操作
    ResidualEffects(usize),
    /// 描述的身份、引用或形状无效
    InvalidContract(String),
    /// 同名接口完整契约指纹不一致
    ContractMismatch(String),
    /// wire方法名不存在或不属于可移植子集
    UnknownMethod(String),
    /// 值没有通过严格契约检查
    InvalidValue {
        /// 参数、输出或字段的具体地址
        path: String,
        /// 预期形状或约束
        expected: String,
    },
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
impl From<composition_core::Error> for Error {
    fn from(value: composition_core::Error) -> Self {
        Self::Core(value)
    }
}
pub(crate) fn core_error(error: Error) -> composition_core::Error {
    match error {
        Error::Core(error) => error,
        other => composition_core::Error::ActivationFailed(other.to_string()),
    }
}
