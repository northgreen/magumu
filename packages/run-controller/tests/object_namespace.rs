//! 复现扩展工具抢占模型统一发送名称的注册边界。
use magumu_run_controller::{
    Error, LocalFuture, Result, Tool, ToolContext, Tools,
};
use serde_json::Value;

struct UnreachableTool;

impl Tool for UnreachableTool {
    fn execute(
        &self,
        _context: ToolContext,
        _args: Value,
    ) -> LocalFuture<Result<Value>> {
        Box::pin(async { panic!("保留名称必须在执行前拒绝") })
    }
}

#[test]
fn extension_cannot_register_unified_send() {
    let mut spec = magumu_tools_provider::builtin::specs().remove(0);
    spec.name = "send".into();
    spec.default_policy = None;
    let result = Tools::default().register(spec, UnreachableTool);
    assert!(matches!(
        result,
        Err(Error::Configuration(message))
            if message == "reserved host tool namespace"
    ));
}
