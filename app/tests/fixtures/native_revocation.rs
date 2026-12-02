// 同一源码用于Manager宿主契约及晚编译的native assembly。
use composition_compat::{
    ComponentValue, Result, Value, component_interface,
    portable::{
        CallContext, CallEffect, Callback, ServiceRef,
        assembly::{PortableAssembly, PreparedComponent},
    },
};
use std::{io::Write, rc::Rc};

/// 嵌套能力必须继承顶层服务的实时撤权租约
#[derive(ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "native_revocation.bundle", version = 1)]
pub struct Bundle {
    /// 容器中签发的对象
    pub objects: Vec<ServiceRef<Leaf>>,
    /// 同一结果中签发的回调
    pub callback: Callback,
}

/// 通过native assembly发布、受Manager信任租约约束的服务
pub struct Authority;
#[component_interface(
    namespace = "native_revocation",
    name = "authority",
    version = 1,
    portable
)]
impl Authority {
    /// 真实业务调用锚点
    pub fn ping(&self) -> Result<String> {
        Ok("authority-live".into())
    }

    /// 返回可独立持有的旧对象
    pub fn object(&self, context: CallContext) -> Result<ServiceRef<Leaf>> {
        ServiceRef::new(context.publish(Rc::new(Leaf))?)
    }

    /// 返回可独立持有的旧回调
    pub fn callback(&self, context: CallContext) -> Result<Callback> {
        Callback::publish(&context, |_, input| {
            Box::pin(async move { Ok(CallEffect::read(input)) })
        })
    }

    /// 同时覆盖DTO及Vec中的嵌套对象与回调
    pub fn nested(&self, context: CallContext) -> Result<Bundle> {
        Ok(Bundle {
            objects: vec![self.object(context.clone())?],
            callback: self.callback(context)?,
        })
    }
}

impl PortableAssembly for Authority {
    type Inputs = String;

    fn prepare_portable(marker: String) -> Result<PreparedComponent> {
        use composition_compat::ExportObject;
        PreparedComponent::new(
            marker.clone(),
            vec![Self::contract()],
            vec![],
            vec![],
            move |context, _| Box::pin(activate(context, marker.clone())),
        )
    }
}

async fn activate(
    ctx: CallContext,
    marker: String,
) -> Result<CallEffect<Value>> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(marker)
        .map_err(|error| {
            composition_compat::Error::Script(error.to_string())
        })?;
    writeln!(file, "initialize").map_err(|error| {
        composition_compat::Error::Script(error.to_string())
    })?;
    let object = ctx.publish(Rc::new(Authority))?;
    Ok(CallEffect::read(Value::List(vec![object.into_value()])))
}

/// 被直接或嵌套签发的对象接口
pub struct Leaf;
#[component_interface(
    namespace = "revoke",
    name = "leaf",
    version = 1,
    portable
)]
impl Leaf {
    /// 撤权前的实际对象调用
    pub fn ping(&self) -> Result<String> {
        Ok("leaf-live".into())
    }
}
