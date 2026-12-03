//! 宿主提供指令来源视图；TUI只定义受管调用入口，文件读取与发布仍归宿主
use composition_compat::{GuestContext, component_interface};
use std::{future::Future, pin::Pin, rc::Rc};

/// 宿主检视的本地实现，返回值保持桥接错误和业务错误两层。
pub type InspectionFuture<'a> = Pin<
    Box<
        dyn Future<
                Output = composition_compat::Result<
                    magumu_orchestration::Result<String>,
                >,
            > + 'a,
    >,
>;

/// 可信宿主实现来源页和显式重载，不向普通内容授予文件访问。
pub trait Handler {
    /// reload为true时先原子发布指令，再以同一清单更新视图。
    fn inspect(&self, reload: bool) -> InspectionFuture<'_>;
}

/// 与宿主来源组件同owner导出，不建立第二份来源状态。
pub struct InstructionInspector {
    /// 由宿主装配的来源页实现。
    pub handler: Rc<dyn Handler>,
}
#[component_interface(
    namespace = "application",
    name = "instruction_inspector",
    version = 1
)]
impl InstructionInspector {
    /// 经core执行明确的检视/重载；普通检视只读取冻结清单。
    pub async fn inspect(
        &self,
        _caller: GuestContext,
        reload: bool,
    ) -> composition_compat::Result<magumu_orchestration::Result<String>> {
        self.handler.inspect(reload).await
    }
}
