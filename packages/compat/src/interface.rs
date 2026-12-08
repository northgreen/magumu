//! 动态接口名称、契约与内核服务槽之间的唯一映射
//!
//! 原生绑定复用原Key身份，不创建平行提供者；restricted保留类型描述发现，
//! 只复制被授予的服务解析能力。知道一个契约不等于拥有调用该服务的权限
use crate::{
    Effect, Endpoint, Error, LocalExecutor, Result, Value, core_error,
};
use composition_core::{
    Activation, BoxFuture, Component, ComponentSpec, Context, Key, Step,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, RwLock},
};
use tracing::Instrument;
mod service_call;

#[derive(Clone)]
struct Service(Endpoint);
/// 共享接口目录；创建受限目录时保留服务槽身份，但隔离未授予的解析入口
#[derive(Clone, Default)]
pub struct Interfaces(Arc<RwLock<InterfaceRegistry>>);
#[derive(Default)]
struct InterfaceRegistry {
    capabilities: BTreeMap<String, crate::Object>,
    grants: Vec<crate::CapabilityGrant>,
    metadata_contracts: BTreeMap<String, crate::ContractDescriptor>,
    policies: BTreeMap<String, PolicyAdapter>,
    keys: BTreeMap<String, Key<Service>>,
    contracts: BTreeMap<String, crate::ContractDescriptor>,
    native: BTreeMap<String, NativeInterface>,
}
type PolicyAdapter = Arc<
    dyn Fn(
            &composition_core::View,
            Value,
            bool,
        ) -> Result<composition_core::View>
        + Send
        + Sync,
>;
#[derive(Clone)]
struct NativeInterface {
    key: composition_core::ServiceKey,
    resolve: Arc<
        dyn Fn(GuestContext) -> crate::LocalFuture<Result<crate::Object>>
            + Send
            + Sync,
    >,
}
impl Interfaces {
    /// 枚举描述不授予调用权限，真实服务由调用作用域解析
    pub fn contracts(&self) -> Vec<crate::Contract> {
        self.0
            .read()
            .expect("interface lock")
            .contracts
            .values()
            .map(|descriptor| descriptor.contract().clone())
            .collect()
    }
    /// 复用显式授予接口的服务槽；保留描述发现，但不给出其余服务的解析能力
    pub fn restricted(&self, names: &[String]) -> Result<Self> {
        let registry = self.0.read().expect("interface lock");
        let mut restricted = InterfaceRegistry {
            capabilities: registry.capabilities.clone(),
            grants: registry.grants.clone(),
            contracts: registry.contracts.clone(),
            metadata_contracts: registry.metadata_contracts.clone(),
            ..Default::default()
        };
        for name in names {
            if let Some(key) = registry.keys.get(name) {
                restricted.keys.insert(name.clone(), *key);
            } else if let Some(native) = registry.native.get(name) {
                restricted.native.insert(name.clone(), native.clone());
            } else {
                return Err(Error::UnknownInterface(name.clone()));
            }
            if let Some(policy) = registry.policies.get(name) {
                restricted.policies.insert(name.clone(), policy.clone());
            }
        }
        Ok(Self(Arc::new(RwLock::new(restricted))))
    }
    /// 共享原服务槽，但不把撤销令牌安装到宿主全局目录
    pub fn guarded(&self, grant: crate::CapabilityGrant) -> Result<Self> {
        grant.check()?;
        let names = {
            let registry = self.0.read().expect("interface lock");
            registry
                .keys
                .keys()
                .chain(registry.native.keys())
                .cloned()
                .collect::<Vec<_>>()
        };
        let restricted = self.restricted(&names)?;
        restricted
            .0
            .write()
            .expect("interface lock")
            .grants
            .push(grant);
        Ok(restricted)
    }
    /// 同步复核全部撤销链，任一撤权保留CapabilityRevoked错误
    pub fn check_grants(&self) -> Result<()> {
        for grant in &self.0.read().expect("interface lock").grants {
            grant.check()?;
        }
        Ok(())
    }
    /// 当前目录保留服务集合，仅继承签发主体的实时撤销链
    pub fn inherit_grants(&self, source: &Self) -> Result<Self> {
        source.check_grants()?;
        let mut directory = self.clone();
        let grants = source.0.read().expect("interface lock").grants.clone();
        for grant in grants {
            directory = directory.guarded(grant)?;
        }
        Ok(directory)
    }
    /// 独立于服务发现的宿主显式能力，普通目录默认没有graph等管理对象
    pub fn grant_capability(
        &self,
        name: String,
        object: crate::Object,
    ) -> Result<()> {
        self.check_grants()?;
        self.0
            .write()
            .expect("interface lock")
            .capabilities
            .insert(name, object);
        Ok(())
    }
    /// 读取显式管理能力并附加本目录撤销链；不存在返回UnknownInterface
    pub fn capability(&self, name: &str) -> Result<crate::Object> {
        self.check_grants()?;
        let object = self
            .0
            .read()
            .expect("interface lock")
            .capabilities
            .get(name)
            .cloned()
            .ok_or_else(|| Error::UnknownInterface(name.into()))?;
        Ok(self.guard_object(object))
    }
    pub(crate) fn guard_object(&self, object: crate::Object) -> crate::Object {
        object
            .with_grants(self.0.read().expect("interface lock").grants.clone())
    }
    /// 诊断反向映射保留运行时名称，不把动态名称泄漏到静态内存
    pub fn name_for(
        &self,
        key: composition_core::ServiceKey,
    ) -> Option<String> {
        let registry = self.0.read().expect("interface lock");
        registry
            .keys
            .iter()
            .find(|(_, value)| value.service() == key)
            .map(|(name, _)| name.clone())
            .or_else(|| {
                registry
                    .native
                    .iter()
                    .find(|(_, value)| value.key == key)
                    .map(|(name, _)| name.clone())
            })
    }
    /// 将获准解析的名称映射到原服务槽；仅知道描述不能取得该键
    pub fn service_key(
        &self,
        name: &str,
    ) -> Result<composition_core::ServiceKey> {
        if let Some(native) =
            self.0.read().expect("interface lock").native.get(name)
        {
            return Ok(native.key);
        }
        Ok(self.key(name)?.service())
    }
    /// 自动导出已有 `Key<S>`，不注册第二个提供者，原生操作和动态调用共享实例
    pub fn bind_native<S>(
        &self,
        key: Key<S>,
        dispatcher: crate::LocalDispatcher,
    ) -> Result<String>
    where
        S: crate::ExportObject + Send + Sync,
    {
        self.bind_native_with::<S, ()>(key, dispatcher)
    }
    /// 绑定原生槽及可传输元数据M，返回契约名称；重复或非法契约拒绝注册
    ///
    /// 分派留在dispatcher所属LocalSet，每次调用核对原提供者代次
    pub fn bind_native_with<S, M>(
        &self,
        key: Key<S>,
        dispatcher: crate::LocalDispatcher,
    ) -> Result<String>
    where
        S: crate::ExportObject + Send + Sync,
        M: crate::ComponentValue + composition_core::Metadata,
    {
        let contract = S::contract();
        let name = contract.interface.key();
        let descriptor = crate::ContractDescriptor::new(contract.clone())?;
        let mut metadata_types = BTreeMap::new();
        let metadata_shape = M::shape(&mut metadata_types);
        let metadata_contract = crate::Contract {
            interface: contract.interface.clone(),
            types: metadata_types,
            methods: BTreeMap::from([(
                "metadata".into(),
                crate::Method {
                    arguments: vec![metadata_shape],
                    output: crate::Shape::Null,
                },
            )]),
        };
        let metadata_contract =
            crate::ContractDescriptor::new(metadata_contract)?;
        let resolve = Arc::new(
            move |ctx: GuestContext| -> crate::LocalFuture<Result<crate::Object>> {
                let dispatcher = dispatcher.clone();
                Box::pin(resolve_native::<S, M>(ctx, key, dispatcher))
            },
        );
        let mut registry = self.0.write().expect("interface lock");
        if registry.keys.contains_key(&name)
            || registry.native.contains_key(&name)
        {
            return Err(Error::Duplicate(name));
        }
        registry.contracts.insert(name.clone(), descriptor);
        registry
            .metadata_contracts
            .insert(name.clone(), metadata_contract.clone());
        registry.policies.insert(
            name.clone(),
            Arc::new(move |view, value, update| {
                metadata_contract.check_arguments(
                    "metadata",
                    std::slice::from_ref(&value),
                )?;
                if update {
                    view.update_service(key.service(), M::from_value(value)?)?;
                    return Ok(view.clone());
                }
                view.intercept_service(key.service(), M::from_value(value)?)
                    .map_err(Error::from)
            }),
        );
        registry.native.insert(
            name.clone(),
            NativeInterface {
                key: key.service(),
                resolve,
            },
        );
        Ok(name)
    }
    /// 登记版本化名称，例如demo.events/v1；空名、无版本路径或重复均拒绝
    pub fn declare(&self, name: &str) -> Result<()> {
        if name.trim().is_empty() || !name.contains('/') {
            return Err(Error::InvalidDefinition(
                "interface must include a version path".into(),
            ));
        }
        let mut keys = self.0.write().expect("interface lock");
        if keys.keys.contains_key(name) || keys.native.contains_key(name) {
            return Err(Error::Duplicate(name.into()));
        }
        keys.keys
            .insert(name.into(), Key::unique("compat.interface"));
        Ok(())
    }
    fn key(&self, name: &str) -> Result<Key<Service>> {
        self.0
            .read()
            .expect("interface lock")
            .keys
            .get(name)
            .copied()
            .ok_or_else(|| Error::UnknownInterface(name.into()))
    }
    /// 同名契约必须完全一致；脚本和原生组件共享同一个内核服务槽
    pub fn declare_contract(
        &self,
        contract: crate::Contract,
    ) -> Result<String> {
        let name = contract.interface.key();
        let descriptor = crate::ContractDescriptor::new(contract)?;
        let mut registry = self.0.write().expect("interface lock");
        if let Some(previous) = registry.contracts.get(&name) {
            if previous.fingerprint() != descriptor.fingerprint() {
                return Err(Error::ContractMismatch(name));
            }
            return Ok(name);
        }
        registry
            .keys
            .entry(name.clone())
            .or_insert_with(|| Key::unique("compat.interface"));
        registry.contracts.insert(name.clone(), descriptor);
        Ok(name)
    }
    /// 克隆已登记描述；不存在返回UnknownInterface，不授予解析或调用能力
    pub fn describe(&self, name: &str) -> Result<crate::Contract> {
        self.descriptor(name)
            .map(|descriptor| descriptor.contract().clone())
    }
    /// 共享已冻结的描述与指纹；只读取元数据，解析和调用仍需实际授权。
    pub fn describe_descriptor(
        &self,
        name: &str,
    ) -> Result<crate::ContractDescriptor> {
        self.descriptor(name)
    }
    fn descriptor(&self, name: &str) -> Result<crate::ContractDescriptor> {
        self.0
            .read()
            .expect("interface lock")
            .contracts
            .get(name)
            .cloned()
            .ok_or_else(|| Error::UnknownInterface(name.into()))
    }
    /// 读取原生策略的值描述；没有元数据适配器时返回UnknownInterface
    pub fn describe_metadata(&self, name: &str) -> Result<crate::Contract> {
        self.0
            .read()
            .expect("interface lock")
            .metadata_contracts
            .get(name)
            .map(|descriptor| descriptor.contract().clone())
            .ok_or_else(|| Error::UnknownInterface(name.into()))
    }
}

/// 原生服务槽与导出对象共享同一个owner；动态目录不重新签发服务身份。
async fn resolve_native<S, M>(
    ctx: GuestContext,
    key: Key<S>,
    dispatcher: crate::LocalDispatcher,
) -> Result<crate::Object>
where
    S: crate::ExportObject + Send + Sync,
    M: crate::ComponentValue + composition_core::Metadata,
{
    let owner = ctx.core.service_owner(key.service()).await?;
    let expected_owner = owner.identity();
    let bridge = ctx.clone();
    let effect = dispatcher
        .clone()
        .execute(ctx, move |executor| {
            Box::pin(async move {
                let object = crate::Object::export_owner(
                    &executor,
                    owner,
                    S::contract(),
                    move |caller, method, args| {
                        Box::pin(invoke_native::<S, M>(
                            caller,
                            key,
                            expected_owner,
                            dispatcher.clone(),
                            method,
                            args,
                        ))
                    },
                )?;
                let _ = bridge;
                Ok(Effect::read(Value::Object(object)))
            })
        })
        .await?;
    let Value::Object(object) = effect.value? else {
        return Err(Error::ValueType("native object"));
    };
    Ok(object)
}

/// call_owned负责逆操作登记；外层只转回结果，不重复拥有清理回执。
async fn invoke_native<S, M>(
    caller: GuestContext,
    key: Key<S>,
    expected_owner: composition_core::BindingId,
    dispatcher: crate::LocalDispatcher,
    method: String,
    args: Vec<Value>,
) -> Result<Effect>
where
    S: crate::ExportObject + Send + Sync,
    M: crate::ComponentValue + composition_core::Metadata,
{
    if caller.core.service_owner(key.service()).await?.identity()
        != expected_owner
    {
        return Err(Error::Core(composition_core::Error::StaleActivation));
    }
    let scope = caller.clone();
    let payload_bytes =
        args.iter().try_fold(method.capacity(), |bytes, value| {
            crate::admission::value_bytes(value, 0)
                .map(|cost| bytes.saturating_add(cost))
        })?;
    let reservation = dispatcher.reserve(&caller, payload_bytes).await?;
    let value = caller
        .core
        .call_owned::<S, M, _, _>(key, move |service, metadata| {
            Box::pin(async move {
                dispatcher
                    .execute_reserved(scope.clone(), reservation, move |_| {
                        Box::pin(async move {
                            let mut scope = scope;
                            scope.metadata = Some(metadata.into_value()?);
                            crate::ExportObject::dispatch(
                                service.as_ref(),
                                scope,
                                method,
                                args,
                            )
                            .await
                        })
                    })
                    .await
                    .map_err(core_error)
            })
        })
        .await?;
    Ok(Effect { value, undo: None })
}

/// 拥有型组件定义；每次激活由backend工厂创建全新实例，不自动迁移状态
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    /// 组件诊断名称，不能为空
    pub name: String,
    /// 已注册后端的名称
    pub backend: String,
    /// 由后端解释的源码或实现定位信息
    pub source: String,
    /// 明确声明的版本化依赖；相同目标合并并优先采用必需声明。
    pub inject: Vec<crate::Requirement<String>>,
    /// 需要预留的完整导出名称，不允许重复
    pub provide: Vec<String>,
}
impl Definition {
    fn spec(&self, interfaces: &Interfaces) -> Result<ComponentSpec> {
        if self.name.trim().is_empty() || self.backend.trim().is_empty() {
            return Err(Error::InvalidDefinition(
                "empty component name/backend".into(),
            ));
        }
        let mut spec = ComponentSpec::new();
        for requirement in &self.inject {
            let key = interfaces.service_key(&requirement.target)?;
            spec = match requirement.presence {
                crate::Presence::Required => spec.inject_service(key),
                crate::Presence::Optional => spec.inject_optional_service(key),
            };
        }
        let mut seen = BTreeSet::new();
        for name in &self.provide {
            if !seen.insert(name) {
                return Err(Error::Duplicate(name.clone()));
            }
            spec = spec.provide_service(interfaces.service_key(name)?);
        }
        Ok(spec)
    }
}
/// 本地后端加载工厂端点；实例化返回的逆操作负责语言资源清理
pub trait Backend {
    /// 准备定义而不激活实例；解析、编译或资源准备失败返回对应错误
    fn load(
        &self,
        executor: &LocalExecutor,
        definition: &Definition,
    ) -> Result<Endpoint>;
}

/// 保留core调用者身份的语言无关门面；目录约束解析，回执仍归真实调用者
#[derive(Clone)]
pub struct GuestContext {
    pub(crate) core: Context,
    interfaces: Interfaces,
    metadata: Option<Value>,
}
impl GuestContext {
    /// 查询已声明依赖的真实提供者owner；未知名称或无效依赖返回错误
    pub async fn provider_owner(
        &self,
        interface: &str,
    ) -> Result<composition_core::ActivationOwner> {
        let key = self.interfaces.service_key(interface)?;
        self.core.service_owner(key).await.map_err(Error::from)
    }
    /// 是否为内核清理路径；撤权不得切断已有释放责任
    pub fn is_cleanup(&self) -> bool {
        self.core.is_cleanup()
    }
    /// 核对原始调用者是否属于指定Runtime
    pub fn belongs_to(&self, runtime: &composition_core::Runtime) -> bool {
        self.core.belongs_to(runtime)
    }
    /// 借用本次原生适配调用合并后的策略值，普通调用可能没有策略
    pub fn metadata(&self) -> Option<&Value> {
        self.metadata.as_ref()
    }
    /// 校验动态策略后派生View；未知接口或策略值不匹配时失败
    pub fn intercept(
        &self,
        view: &composition_core::View,
        interface: &str,
        metadata: Value,
    ) -> Result<composition_core::View> {
        let adapter = self
            .interfaces
            .0
            .read()
            .expect("interface lock")
            .policies
            .get(interface)
            .cloned()
            .ok_or_else(|| Error::UnknownInterface(interface.into()))?;
        adapter(view, metadata, false)
    }
    /// 实时更新View当前层策略；校验失败不替换旧值
    pub fn update_intercept(
        &self,
        view: &composition_core::View,
        interface: &str,
        metadata: Value,
    ) -> Result<()> {
        let adapter = self
            .interfaces
            .0
            .read()
            .expect("interface lock")
            .policies
            .get(interface)
            .cloned()
            .ok_or_else(|| Error::UnknownInterface(interface.into()))?;
        adapter(view, metadata, true)?;
        Ok(())
    }
    /// 返回可签发代码租约的owner，不传递调用者的依赖权限
    pub fn core_owner(&self) -> composition_core::ActivationOwner {
        self.core.owner()
    }
    /// 提交直属子实例退役；由core校验父代次和归属，不等待排空
    pub async fn retire_child(
        &self,
        child: composition_core::FiberId,
    ) -> Result<()> {
        self.core.retire_child(child).await.map_err(Error::from)
    }
    /// 克隆当前解析目录，保留原槽身份和实时撤销链
    pub fn interfaces(&self) -> Interfaces {
        self.interfaces.clone()
    }
    /// 保留调用方资源记账身份，同时仅使用代码所有者授予的服务解析目录
    pub fn with_interfaces(&self, interfaces: Interfaces) -> Self {
        Self {
            core: self.core.clone(),
            interfaces,
            metadata: self.metadata.clone(),
        }
    }
    /// 返回当前调用者的解析视图，不读取提供者私有目录
    pub fn view(&self) -> composition_core::View {
        self.core.view()
    }
    /// 检查撤权后在本代次下创建子实例，core同步接管子退役回执
    pub async fn spawn(
        &self,
        component: Component,
        view: composition_core::View,
    ) -> Result<composition_core::FiberId> {
        self.interfaces.check_grants()?;
        self.core.spawn(component, view).await.map_err(Error::from)
    }
    /// 将获准解析的接口映射到隔离域；未知名称返回UnknownInterface
    pub fn isolate(
        &self,
        view: &composition_core::View,
        interface: &str,
        realm: composition_core::RealmId,
    ) -> Result<composition_core::View> {
        Ok(
            view.isolate_service(
                self.interfaces.service_key(interface)?,
                realm,
            ),
        )
    }
    /// 由可信适配器组合core身份与目录，不重新签发代次
    pub fn new(core: Context, interfaces: Interfaces) -> Self {
        Self {
            core,
            interfaces,
            metadata: None,
        }
    }
    pub(crate) fn cleanup(&self, core: Context) -> Self {
        Self::new(core, self.interfaces.clone())
    }
    pub(crate) fn check_grants(&self) -> Result<()> {
        if self.is_cleanup() {
            return Ok(());
        }
        self.interfaces.check_grants()
    }
    pub(crate) async fn retain_undo(
        &self,
        undo: composition_core::Undo,
    ) -> Result<()> {
        self.core
            .effect("compat orphan reply", move || async move {
                Ok(composition_core::Effect::new((), undo))
            })
            .await
            .map_err(Error::from)
    }
    /// 本次操作记账的实例与代次，跨Runtime不可只比较此数值
    pub fn identity(&self) -> composition_core::BindingId {
        self.core.identity()
    }
    /// 观察原代次是否仍安装；不代替执行期间的pin_installed租约
    pub async fn validate_installed(&self) -> Result<()> {
        self.core.validate_installed().await.map_err(Error::from)
    }
    /// 获取包含清理期在内的代码租约；取消等待同样释放未读回复中的租约
    pub async fn pin_installed(&self) -> Result<composition_core::CallLease> {
        self.core.pin_installed().await.map_err(Error::from)
    }
    /// 经原服务槽调用端点，交付结果前登记逆操作
    ///
    /// 普通路径同步复核撤权；清理沿已提交绑定继续。等待取消不中止已接受获取
    pub async fn call(&self, interface: &str, value: Value) -> Result<Value> {
        if !self.is_cleanup() {
            self.interfaces.check_grants()?;
        }
        let key = self.interfaces.key(interface)?;
        service_call::call(self, key, value).await
    }
    /// 填充本代次已声明的端点服务；core在激活完成后统一发布
    pub async fn provide(
        &self,
        interface: &str,
        endpoint: Endpoint,
    ) -> Result<()> {
        self.core
            .provide(self.interfaces.key(interface)?, Service(endpoint))
            .await
            .map_err(Error::from)
    }
    /// 读取目录描述；UnknownInterface表示没有该契约，不执行服务发现
    pub fn describe(&self, interface: &str) -> Result<crate::Contract> {
        self.interfaces.describe(interface)
    }
    /// 完整指纹匹配后将Object发布到同一端点槽；不改变对象owner或origin
    pub async fn provide_object(
        &self,
        executor: &LocalExecutor,
        object: crate::Object,
    ) -> Result<()> {
        let name = object.contract().interface.key();
        let registered = self.interfaces.descriptor(&name)?;
        if registered.fingerprint() != object.fingerprint() {
            return Err(Error::ContractMismatch(name));
        }
        self.provide(
            &name,
            executor.endpoint(move |_, _| {
                let object = object.clone();
                Box::pin(async move { Ok(Effect::read(Value::Object(object))) })
            })?,
        )
        .await
    }
    /// 实时复核撤权并解析已声明依赖，返回附带原授权链的真实Object
    ///
    /// 动态对象核对完整指纹；原生对象复用原槽和owner，均不暴露裸实现
    pub async fn require_object(
        &self,
        interface: &str,
    ) -> Result<crate::Object> {
        self.interfaces.check_grants()?;
        let native = self
            .interfaces
            .0
            .read()
            .expect("interface lock")
            .native
            .get(interface)
            .cloned();
        if let Some(native) = native {
            return (native.resolve)(self.clone())
                .await
                .map(|object| self.interfaces.guard_object(object));
        }
        let contract = self.interfaces.descriptor(interface)?;
        let Value::Object(object) = self.call(interface, Value::Null).await?
        else {
            return Err(Error::ValueType("object service"));
        };
        if contract.fingerprint() != object.fingerprint() {
            return Err(Error::ContractMismatch(interface.into()));
        }
        Ok(self.interfaces.guard_object(object))
    }
    /// 读取本代次已提交绑定；可选缺席返回 None，其余错误继续传递。
    pub async fn require_optional_object(
        &self,
        interface: &str,
    ) -> Result<Option<crate::Object>> {
        self.interfaces.check_grants()?;
        let key = self.interfaces.service_key(interface)?;
        if self.core.optional_service_owner(key).await?.is_none() {
            self.interfaces.check_grants()?;
            return Ok(None);
        }
        self.require_object(interface).await.map(Some)
    }
    /// 在core记账范围投递Send工厂，真实对象由目标域创建。
    ///
    /// 接受后core持续接收完整Effect，观察者取消仍登记逆操作。
    /// 堆捕获负载应使用execute_sized显式申报字节。
    pub async fn execute(
        &self,
        dispatcher: crate::LocalDispatcher,
        factory: impl FnOnce(LocalExecutor) -> crate::LocalFuture<Result<Effect>>
        + Send
        + 'static,
    ) -> Result<Value> {
        let bytes = std::mem::size_of_val(&factory);
        self.execute_sized(dispatcher, bytes, factory).await
    }
    /// 申报工厂拥有型捕获字节并经core受理，保留原owner与授权检查。
    pub async fn execute_sized(
        &self,
        dispatcher: crate::LocalDispatcher,
        payload_bytes: usize,
        factory: impl FnOnce(LocalExecutor) -> crate::LocalFuture<Result<Effect>>
        + Send
        + 'static,
    ) -> Result<Value> {
        if !self.is_cleanup() {
            self.interfaces.check_grants()?;
        }
        let permit = dispatcher.reserve(self, payload_bytes).await?;
        self.check_grants()?;
        let context = self.clone();
        self.core
            .effect("compat worker factory", move || async move {
                dispatcher
                    .execute_reserved(context, permit, factory)
                    .await
                    .map_err(core_error)
            })
            .await
            .map_err(Error::from)?
    }
    /// 在本调用者记账范围内调用回调，先复核目录与端点原授权
    ///
    /// 接受后由core持有future，取消观察不会丢失回执；撤权保留明确错误类型
    pub async fn invoke(
        &self,
        endpoint: Endpoint,
        value: Value,
    ) -> Result<Value> {
        if !self.is_cleanup() {
            self.interfaces.check_grants()?;
            // 回调转交给其他主体后，仍须检查端点原授权，不能只查caller目录
            endpoint.check_grants()?;
        }
        let context = self.clone();
        let span = tracing::Span::current();
        let permit = endpoint.reserve(self, &value).await?;
        self.check_grants()?;
        self.core
            .effect("compat endpoint", move || {
                async move {
                    endpoint
                        .call_reserved(context, value, permit)
                        .await
                        .map_err(core_error)
                }
                .instrument(span)
            })
            .await
            .map_err(Error::from)?
    }
}
/// 线程绑定的定义加载器；工厂存入本地执行器，不把真实语言对象变成Send
pub struct Loader {
    executor: LocalExecutor,
    interfaces: Interfaces,
    backends: BTreeMap<String, Rc<dyn Backend>>,
}
impl Loader {
    /// 用已有工厂端点构造定义，校验依赖声明但不立即激活
    pub fn from_factory(
        &self,
        definition: Definition,
        endpoint: Endpoint,
    ) -> Result<Component> {
        let spec = definition.spec(&self.interfaces)?;
        Ok(self.component(&definition.name, spec, endpoint))
    }
    /// 克隆加载器的统一接口目录
    pub fn interfaces(&self) -> Interfaces {
        self.interfaces.clone()
    }
    /// 使用同一LocalSet的执行器及目录创建空后端集合
    pub fn new(executor: LocalExecutor, interfaces: Interfaces) -> Self {
        Self {
            executor,
            interfaces,
            backends: BTreeMap::new(),
        }
    }
    /// 登记本地后端；同名返回Duplicate，不覆盖原后端
    pub fn backend(
        &mut self,
        name: &str,
        backend: impl Backend + 'static,
    ) -> Result<()> {
        if self.backends.contains_key(name) {
            return Err(Error::Duplicate(name.into()));
        }
        self.backends.insert(name.into(), Rc::new(backend));
        Ok(())
    }
    /// 校验定义并准备对应后端工厂，未知后端返回UnknownBackend
    pub fn load(&self, definition: Definition) -> Result<Component> {
        let spec = definition.spec(&self.interfaces)?;
        let backend = self
            .backends
            .get(&definition.backend)
            .ok_or_else(|| Error::UnknownBackend(definition.backend.clone()))?;
        let endpoint = backend.load(&self.executor, &definition)?;
        Ok(self.component(&definition.name, spec, endpoint))
    }
    /// 用本地Rust工厂创建相同协议的定义；副作用必须通过Effect交还core
    pub fn native<F>(
        &self,
        definition: Definition,
        factory: F,
    ) -> Result<Component>
    where
        F: Fn(GuestContext, Value) -> crate::LocalFuture<Result<Effect>>
            + 'static,
    {
        let spec = definition.spec(&self.interfaces)?;
        Ok(self.component(
            &definition.name,
            spec,
            self.executor.endpoint(factory)?,
        ))
    }
    fn component(
        &self,
        name: &str,
        spec: ComponentSpec,
        factory: Endpoint,
    ) -> Component {
        let interfaces = self.interfaces.clone();
        Component::new(name, spec, move || ForeignActivation {
            factory: factory.clone(),
            continuation: None,
            interfaces: interfaces.clone(),
        })
    }
}
struct ForeignActivation {
    factory: Endpoint,
    continuation: Option<Endpoint>,
    interfaces: Interfaces,
}
impl Activation for ForeignActivation {
    fn next(
        &mut self,
        context: Context,
    ) -> BoxFuture<'_, composition_core::Result<Step>> {
        let endpoint = self
            .continuation
            .take()
            .unwrap_or_else(|| self.factory.clone());
        let interfaces = self.interfaces.clone();
        Box::pin(async move {
            let guest = GuestContext::new(context, interfaces);
            let value = guest
                .invoke(endpoint, Value::Null)
                .await
                .map_err(core_error)?;
            if let Value::Variant {
                type_name,
                case,
                value,
            } = value
                && type_name == "composition.activation"
                && case == "continue"
            {
                let Value::Handle(endpoint) = *value else {
                    return Err(core_error(Error::ValueType("continuation")));
                };
                // 每次只交出一个Continue边界，使core先记录本阶段资源，
                // 再决定继续还是因目标变化进入清理，不能在此循环所有阶段
                self.continuation = Some(endpoint);
                return Ok(Step::Continue(composition_core::Undo::noop()));
            }
            Ok(Step::done())
        })
    }
}
