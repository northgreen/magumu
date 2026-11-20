//! 显式副作用回执：获取成功即把释放责任交给内核，而不是依赖异步Drop
//!
//! 回执按获取顺序记录、逆序执行；清理失败保留Faulted和依赖，不自动重试FnOnce。
//! 这里只表达资源释放，不保证撤销外部业务事实，例如已经写入的文件内容
use crate::{Context, Result};
use std::{future::Future, pin::Pin};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One-shot inverse. Normal disposal always awaits it; no async work in Drop.
type Inverse = Box<dyn FnOnce(Context) -> BoxFuture<'static, Result<()>> + Send>;
/// 一次性逆操作；空回执不占清理队列，非空回执由运行时显式等待完成
pub struct Undo(Option<Inverse>);
impl Undo {
    pub fn new<F, Fut>(inverse: F) -> Self
    where
        F: FnOnce(Context) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self(Some(Box::new(move |ctx| Box::pin(inverse(ctx)))))
    }
    pub fn noop() -> Self {
        Self(None)
    }
    pub(crate) async fn run(self, ctx: Context) -> Result<()> {
        match self.0 {
            Some(inverse) => inverse(ctx).await,
            None => Ok(()),
        }
    }
    pub(crate) fn is_noop(&self) -> bool {
        self.0.is_none()
    }
}

/// 成功操作的值与释放责任，必须整体返回运行时，不能提前拆走逆操作
pub struct Effect<T> {
    pub value: T,
    pub undo: Undo,
}
impl<T> Effect<T> {
    pub fn new(value: T, undo: Undo) -> Self {
        Self { value, undo }
    }
    pub fn read(value: T) -> Self {
        Self::new(value, Undo::noop())
    }
}

/// 激活步骤边界；最终Done也可能携带资源，必须先记账再发布服务
pub enum Step {
    Continue(Undo),
    Done(Undo),
}
impl Step {
    pub fn done() -> Self {
        Self::Done(Undo::noop())
    }
    pub(crate) fn split(self) -> (bool, Undo) {
        match self {
            Self::Continue(undo) => (false, undo),
            Self::Done(undo) => (true, undo),
        }
    }
}

pub(crate) struct Receipt {
    pub id: u64,
    pub label: String,
    pub undo: Undo,
}
