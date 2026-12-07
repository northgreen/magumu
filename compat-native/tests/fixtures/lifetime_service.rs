//! 独立能力生命周期测试服务，不扩展正式业务接口协议
use composition_compat::{
    ComponentValue, PortableValue, Result, component_interface,
    portable::{CallContext, CallEffect, Callback, ServiceRef},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// 用别名验证容器中的能力证明和真实传输，不依赖标识符匹配
pub type NestedCallback = Callback;

/// 嵌套 DTO 同时携带回调与类型化对象
#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "lease.nested", version = 1)]
pub struct Nested {
    /// 回调与对象在同一名义记录中递归传输
    pub callback: Callback,
    /// 同时保留空槽与有值槽的递归回调容器
    pub callbacks: Vec<Option<NestedCallback>>,
    /// 保留完整 Counter 契约的显式对象引用
    pub object: ServiceRef<LeaseCounter>,
}

/// 每次调用递增计数，观察真实业务副作用
#[derive(Default)]
pub struct LeaseCounter(Cell<u64>);
#[component_interface(
    namespace = "lease",
    name = "counter",
    version = 1,
    portable
)]
impl LeaseCounter {
    /// 同一对象连续调用必须观察连续计数
    pub fn bump(&self) -> Result<u64> {
        self.0.set(self.0.get() + 1);
        Ok(self.0.get())
    }
}

/// 保存跨请求能力的独立测试服务
#[derive(Default)]
pub struct LeaseService {
    saved: RefCell<Option<Nested>>,
}
#[component_interface(
    namespace = "lease",
    name = "service",
    version = 1,
    portable
)]
impl LeaseService {
    /// 宿主回调内撤权并返回同实例能力，保留原始明确错误
    pub async fn revoke_return(
        &self,
        context: CallContext,
        callback: Callback,
    ) -> Result<()> {
        let _: Callback = callback.call(&context, ()).await?;
        Ok(())
    }
    /// 同时发布一个回调与一个类型化对象
    pub fn nested(&self, context: CallContext) -> Result<Nested> {
        let callback = Callback::publish(&context, |_, value| {
            Box::pin(async move { Ok(CallEffect::read(value)) })
        })?;
        Ok(Nested {
            callback: callback.clone(),
            callbacks: vec![None, Some(callback)],
            object: ServiceRef::new(
                context.publish(Rc::new(LeaseCounter::default()))?,
            )?,
        })
    }
    /// 调用宿主签发的能力，再原样回传 DTO，宿主可在后续请求继续调用
    pub async fn exchange(
        &self,
        context: CallContext,
        nested: Nested,
    ) -> Result<Nested> {
        assert_eq!(nested.callbacks.len(), 2);
        assert!(nested.callbacks[0].is_none());
        for callback in
            [&nested.callback, nested.callbacks[1].as_ref().unwrap()]
        {
            let text: String =
                callback.call(&context, "module".to_owned()).await?;
            assert_eq!(text, "host:module");
        }
        let counter =
            LeaseCounterClient::new(nested.object.object.clone(), context)?;
        assert_eq!(counter.bump().await?, 1);
        Ok(nested)
    }
    /// 模块保存原始本地引用，同时向宿主交付外部视图
    pub fn publish_saved(&self, context: CallContext) -> Result<Nested> {
        let nested = self.nested(context)?;
        *self.saved.borrow_mut() = Some(nested.clone());
        Ok(nested)
    }
    /// 宿主轮询屏障隔开两次自调用，本地引用始终保持
    pub async fn own_twice(&self, context: CallContext) -> Result<u64> {
        let nested = self.nested(context.clone())?;
        for text in ["first", "second"] {
            let output: String =
                nested.callback.call(&context, text.to_owned()).await?;
            assert_eq!(output, text);
            context.sleep(0).await?;
        }
        let counter =
            LeaseCounterClient::new(nested.object.object, context.clone())?;
        assert_eq!(counter.bump().await?, 1);
        context.sleep(0).await?;
        counter.bump().await
    }
    /// 保存能力供后续请求使用，不依赖原请求仍在执行
    pub fn remember(&self, nested: Nested) -> Result<()> {
        *self.saved.borrow_mut() = Some(nested);
        Ok(())
    }
    /// 在新请求中使用此前保存的嵌套能力
    pub async fn recall(
        &self,
        context: CallContext,
        text: String,
    ) -> Result<(String, u64)> {
        let nested = self.saved.borrow().as_ref().unwrap().clone();
        let text = nested.callback.call(&context, text).await?;
        let counter = LeaseCounterClient::new(nested.object.object, context)?;
        Ok((text, counter.bump().await?))
    }
    /// 结束模块本地保存，宿主委托仍遵守 caller 清理边界
    pub fn forget(&self) -> Result<()> {
        self.saved.borrow_mut().take();
        Ok(())
    }
}
