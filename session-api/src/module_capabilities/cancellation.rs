//! 推送式取消避免长时间 HostCall 占住模块单请求的 ABI 恢复槽。
use composition_compat::component_interface;

/// 模块发布的类型化停止通知；处理器只唤醒本模块自己的取消令牌。
pub struct StopSignal(Box<dyn Fn()>);
impl StopSignal {
    /// 构建局部停止信号，没有宿主内存、Runtime 或授权句柄。
    pub fn new(signal: impl Fn() + 'static) -> Self {
        Self(Box::new(signal))
    }
}
#[component_interface(
    namespace = "agent",
    name = "module_stop_signal",
    version = 1,
    portable
)]
impl StopSignal {
    /// 宿主通过独立受管回调发送取消，不占用原执行请求的 Host 通道。
    pub fn stop(&self) -> composition_compat::Result<()> {
        (self.0)();
        Ok(())
    }
}
