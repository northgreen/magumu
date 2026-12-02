//! 显式副作用回执：获取成功即把释放责任交给内核，而不是依赖异步Drop
//!
//! 回执按获取顺序记录、逆序执行；清理失败保留Faulted和依赖，不自动重试FnOnce。
//! 这里只表达资源释放，不保证撤销外部业务事实，例如已经写入的文件内容
use crate::{Context, Result};
use std::{future::Future, pin::Pin};

/// 内核可调度的Send future；借用寿命由调用接口约束
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One-shot inverse. Normal disposal always awaits it; no async work in Drop.
type Inverse =
    Box<dyn FnOnce(Context) -> BoxFuture<'static, Result<()>> + Send>;
/// 一次性逆操作；空回执不占清理队列，非空回执由运行时显式等待完成
pub struct Undo(Option<Inverse>);
impl Undo {
    /// 封装一次性异步释放；内核以清理Context调用，失败后不自动重试
    pub fn new<F, Fut>(inverse: F) -> Self
    where
        F: FnOnce(Context) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        Self(Some(Box::new(move |ctx| Box::pin(inverse(ctx)))))
    }
    /// 显式空回执；驱动器不为其累积清理条目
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
    /// 获取成功后可交付给调用者的结果
    pub value: T,
    /// 与结果对应的释放责任，由运行时接管
    pub undo: Undo,
}
impl<T> Effect<T> {
    /// 将结果和已知成功副作用的逆操作绑定成一个回执
    pub fn new(value: T, undo: Undo) -> Self {
        Self { value, undo }
    }
    /// 表示没有待释放副作用的只读结果
    pub fn read(value: T) -> Self {
        Self::new(value, Undo::noop())
    }
}

/// 激活步骤边界；最终Done也可能携带资源，必须先记账再发布服务
pub enum Step {
    /// 先登记本步回执，再允许运行时检查下一激活边界
    Continue(Undo),
    /// 先登记最终回执，目标未变化时才发布服务
    Done(Undo),
}
impl Step {
    /// 不含新资源的最终步骤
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
