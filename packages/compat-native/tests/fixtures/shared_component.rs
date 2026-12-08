// 基础回归保留既有测试角色名，业务实现与全部接口来自正式共享 crate
// 正式 API 的 Echo 依赖 Greeter；旧回归以 Greeter 指称复杂调用方
pub use composition_dual_components::{
    Audit, AuditClient, Child, ChildClient, Counter, CounterClient,
    Echo as Greeter, EchoClient as GreeterClient, EchoInputs as GreeterInputs,
    Greeter as Echo, GreeterClient as EchoClient, GreeterInputs as EchoInputs,
};
