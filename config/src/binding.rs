//! 类型化装配只校验一次Schema；读取直接解码结构化单段值。
use crate::{
    Definition, JsonSchema,
    protocol::{
        ConfigurationBinder, ConfigurationBinderClient,
        ConfigurationReaderClient, ConfigurationSnapshot,
    },
};
use composition_compat::{
    Error, GuestContext, Result,
    portable::{CallContext, ServiceObject, ServiceRef},
};
use serde::de::DeserializeOwned;
use std::marker::PhantomData;

/// 宿主授予的单段配置能力；不包含全局目录或字符串查询入口。
///
/// 本地装配Inputs持有此值，直到真实组件激活才调用activate。
/// portable 装配通过 requires 能力槽授予同一 Binder；绑定只经能力槽传递。
pub struct ConfigBinding<T> {
    binder: ServiceObject,
    marker: PhantomData<fn() -> T>,
}
impl<T> Clone for ConfigBinding<T> {
    fn clone(&self) -> Self {
        Self {
            binder: self.binder.clone(),
            marker: PhantomData,
        }
    }
}
impl<T> ConfigBinding<T> {
    /// 从宿主授予的Binder建立机械装配输入，完整核对协议指纹。
    pub fn new(binder: impl Into<ServiceObject>) -> Result<Self> {
        let binder = ServiceRef::<ConfigurationBinder>::new(binder.into())?;
        Ok(Self {
            binder: binder.object,
            marker: PhantomData,
        })
    }
}
impl<T: JsonSchema + DeserializeOwned> ConfigBinding<T> {
    /// 只能在真实组件owner建立后解析；不要传临时安装Scope。
    pub async fn resolve(&self, owner: &GuestContext) -> Result<ConfigRef<T>> {
        let binder =
            ConfigurationBinderClient::new(self.binder.clone(), owner.clone())?;
        let mut reference =
            ConfigRef::activate(binder, owner.clone().into()).await?;
        reference.local_reads = true;
        Ok(reference)
    }
}

/// 受检的单段读取引用；不保存全局配置，或者重复构造Schema。
pub struct ConfigRef<T> {
    reader: ConfigurationReaderClient,
    identity: (String, String, u64),
    local_reads: bool,
    marker: PhantomData<fn() -> T>,
}
impl<T> Clone for ConfigRef<T> {
    fn clone(&self) -> Self {
        Self {
            reader: self.reader.clone(),
            identity: self.identity.clone(),
            local_reads: self.local_reads,
            marker: PhantomData,
        }
    }
}

/// 类型化值及其对应的原始Schema身份和revision。
#[derive(Clone, Debug)]
pub struct ConfigSnapshot<T> {
    /// 注册段身份，不等同于文件位置。
    pub definition: String,
    /// 包含文档的Schema指纹。
    pub fingerprint: String,
    /// 本次读取对应的注册修订。
    pub revision: u64,
    /// 实际serde解码结果，保留真实默认值和显式null语义。
    pub value: T,
}
impl<T: JsonSchema + DeserializeOwned> ConfigRef<T> {
    /// 手动及portable装配入口；只接受已授予的单段Binder客户端。
    pub async fn activate(
        binder: ConfigurationBinderClient,
        context: CallContext,
    ) -> Result<Self> {
        let granted = binder.activate().await?;
        let reader = ConfigurationReaderClient::new(granted.object, context)?;
        let snapshot = reader.read().await?;
        let expected = Definition::typed::<T>("typed")
            .and_then(|definition| definition.compile())
            .map_err(|_| invalid("typed-schema"))?;
        if expected.fingerprint() != snapshot.fingerprint {
            return Err(invalid("typed-schema-mismatch"));
        }
        // 绑定时检查serde兼容性；后续读取只解码，不生成或编译Schema。
        decode::<T>(snapshot.clone())?;
        Ok(Self {
            reader,
            identity: (
                snapshot.definition,
                snapshot.fingerprint,
                snapshot.revision,
            ),
            local_reads: false,
            marker: PhantomData,
        })
    }

    /// 使用本地ConfigBinding解析的激活上下文读取。
    ///
    /// portable或手动activate的引用须用read_in，避免复用失效ABI通道。
    pub async fn read(&self) -> Result<ConfigSnapshot<T>> {
        if !self.local_reads {
            return Err(invalid("requires-call-context"));
        }
        self.decode_snapshot(self.reader.read().await?)
    }

    /// 使用本次方法的调用通道读取，适用于内置、外置Rust及其他后端。
    ///
    /// 跨ABI调用通道只在当前请求有效，不能复用激活时的CallContext。
    /// 更换通道不会更换Reader固定的消费代次或签发来源。
    pub async fn read_in(
        &self,
        context: impl Into<CallContext>,
    ) -> Result<ConfigSnapshot<T>> {
        self.decode_snapshot(self.reader.in_context(context).read().await?)
    }

    fn decode_snapshot(
        &self,
        snapshot: ConfigurationSnapshot,
    ) -> Result<ConfigSnapshot<T>> {
        if (
            &snapshot.definition,
            &snapshot.fingerprint,
            snapshot.revision,
        ) != (&self.identity.0, &self.identity.1, self.identity.2)
        {
            return Err(invalid("snapshot-identity-changed"));
        }
        decode(snapshot)
    }
}
fn decode<T: DeserializeOwned>(
    snapshot: ConfigurationSnapshot,
) -> Result<ConfigSnapshot<T>> {
    let json = snapshot
        .value
        .into_json()
        .map_err(|_| invalid("configuration-data"))?;
    let value =
        serde_json::from_value(json).map_err(|_| invalid("typed-decode"))?;
    Ok(ConfigSnapshot {
        definition: snapshot.definition,
        fingerprint: snapshot.fingerprint,
        revision: snapshot.revision,
        value,
    })
}
fn invalid(constraint: &str) -> Error {
    Error::InvalidOperation(format!("configuration:{constraint}"))
}
