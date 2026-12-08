//! Lua测试共享的协议构造工具，只用于夹具，不加入生产调用链
pub fn lua(source: impl AsRef<str>) -> String {
    format!(
        "local protocol = (function()\n{}\nend)()\n{}",
        include_str!("../fixtures/protocol.lua"),
        source.as_ref(),
    )
}
