//! 可复用组件定义，不保存某次运行的可变状态
//!
//! Spec固定依赖和输出槽；工厂为每次激活创建独立Activation。
//! 依赖变化可能重新激活，因此工厂不能隐式重放文件写入等业务操作
use crate::{
    BoxFuture, Context, Key, Metadata, Result, Step, coeffect::Policy,
    key::ErasedKey,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// 插入后不可变的依赖和导出声明；声明本身不创建或发布服务
#[derive(Clone, Default)]
pub struct ComponentSpec {
    pub(crate) inject: BTreeMap<ErasedKey, Option<Policy>>,
    pub(crate) optional: BTreeSet<ErasedKey>,
    pub(crate) provide: BTreeSet<ErasedKey>,
}
impl ComponentSpec {
    /// 声明不透明服务依赖，复用原服务槽
    pub fn inject_service(mut self, key: crate::ServiceKey) -> Self {
        self.optional.remove(&key.0);
        self.inject.insert(key.0, None);
        self
    }
    /// 声明不透明服务导出；唯一性由插入时的键和域共同检查
    pub fn provide_service(mut self, key: crate::ServiceKey) -> Self {
        self.provide.insert(key.0);
        self
    }
    /// 创建不含依赖或导出的声明
    pub fn new() -> Self {
        Self::default()
    }
    /// 声明类型化依赖，使用默认元数据
    pub fn inject<S: Send + Sync + 'static>(mut self, key: Key<S>) -> Self {
        self.optional.remove(&key.erased());
        self.inject.insert(key.erased(), None);
        self
    }
    /// 声明依赖及组件自身策略；调用时再与View中的外层策略合并
    pub fn inject_with<S: Send + Sync + 'static, M: Metadata>(
        mut self,
        key: Key<S>,
        metadata: M,
    ) -> Self {
        self.optional.remove(&key.erased());
        self.inject
            .insert(key.erased(), Some(Policy::new(metadata)));
        self
    }
    /// 声明可选服务；缺失仍激活，提供者变化后排空并重新激活。
    /// 同键必需声明优先，与声明顺序无关。
    pub fn inject_optional_service(mut self, key: crate::ServiceKey) -> Self {
        if let std::collections::btree_map::Entry::Vacant(entry) =
            self.inject.entry(key.0)
        {
            entry.insert(None);
            self.optional.insert(key.0);
        }
        self
    }
    /// 声明类型化可选依赖；缺失访问返回OptionalDependencyMissing。
    pub fn inject_optional<S: Send + Sync + 'static>(
        self,
        key: Key<S>,
    ) -> Self {
        self.inject_optional_service(crate::ServiceKey(key.erased()))
    }
    /// 声明可选依赖及调用策略；同键必需声明保留其策略。
    pub fn inject_optional_with<S: Send + Sync + 'static, M: Metadata>(
        mut self,
        key: Key<S>,
        metadata: M,
    ) -> Self {
        if !self.inject.contains_key(&key.erased())
            || self.optional.contains(&key.erased())
        {
            self.inject
                .insert(key.erased(), Some(Policy::new(metadata)));
            self.optional.insert(key.erased());
        }
        self
    }
    /// 预留类型化服务输出，激活时必须通过Context::provide填充
    pub fn provide<S: Send + Sync + 'static>(mut self, key: Key<S>) -> Self {
        self.provide.insert(key.erased());
        self
    }
}

/// 每次next只推进一个惯性步骤；错误不能留下未追踪的副作用
pub trait Activation: Send + 'static {
    /// 推进一个受管步骤；成功资源必须随Step携带逆操作，不能留到后续步骤才登记
    fn next(&mut self, context: Context) -> BoxFuture<'_, Result<Step>>;
}

/// 可复用定义；工厂捕获配置，每次激活创建新状态，不隐式迁移旧状态
#[derive(Clone)]
pub struct Component {
    pub(crate) name: String,
    pub(crate) spec: ComponentSpec,
    pub(crate) factory: Arc<dyn Fn() -> Box<dyn Activation> + Send + Sync>,
}
impl Component {
    /// 仅创建定义；插入Runtime后才分配实例身份，并在依赖满足时调用工厂
    pub fn new<F, A>(
        name: impl Into<String>,
        spec: ComponentSpec,
        factory: F,
    ) -> Self
    where
        F: Fn() -> A + Send + Sync + 'static,
        A: Activation,
    {
        Self {
            name: name.into(),
            spec,
            factory: Arc::new(move || Box::new(factory())),
        }
    }
}
