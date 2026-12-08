//! 稳定服务器能力身份；名称转换绝无赋权副作用。
use sha2::{Digest, Sha256};
/// 服务器候选组的确定性身份。
pub fn group_name(server: &str) -> String {
    if server.len() <= 100
        && !server.is_empty()
        && server
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return format!("mcp.{server}");
    }
    format!("mcp.{:x}", Sha256::digest(server.as_bytes()))
}
