//! 本地与动态模块共用的最小业务，不链接TUI或展示器实现
use composition_compat::{Component, component_interface};

#[derive(Default, Component)]
#[component(portable, input_name = "measure.echo.inputs")]
/// 两种部署共用的数据回声与派生对象压力服务
pub struct Echo {}
#[component_interface(
    namespace = "measure",
    name = "echo",
    version = 1,
    portable
)]
impl Echo {
    /// 数据回声隔离跨边界传输成本
    pub fn echo(&self, text: String) -> composition_compat::Result<String> {
        Ok(text)
    }
    /// 返回对象用来压测正常远端目标释放
    pub fn child(
        &self,
        context: composition_compat::portable::CallContext,
    ) -> composition_compat::Result<
        composition_compat::portable::ServiceRef<Echo>,
    > {
        composition_compat::portable::ServiceRef::new(
            context.publish(std::rc::Rc::new(Echo {}))?,
        )
    }
    /// 未转交宿主的目标仍由guest表保留到实例销毁，单独测量此边界
    pub fn abandoned(
        &self,
        context: composition_compat::portable::CallContext,
    ) -> composition_compat::Result<()> {
        drop(context.publish(std::rc::Rc::new(Echo {}))?);
        Ok(())
    }
}
