//! 固定JSON对象键顺序，使权限匹配及展示不受依赖的preserve_order特性影响。
//!
//! 这里只按键排序，保留数组顺序、数字域及字符串原值，不宣称RFC 8785规范化。
//! 原数据保持不变；网络Adapter自行决定供应商所需的传输形状。
use serde_json::Value;

/// 返回递归排序对象键的副本，供整参数正则与跨部署文本展示使用。
/// 不调整数组元素次序，不把类型化组件数据重新编码为JSON。
pub fn sorted(value: &Value) -> Value {
    let mut output = value.clone();
    output.sort_all_objects();
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_order_is_stable_and_array_and_input_remain_unchanged() {
        let left: Value = serde_json::from_str(
            r#"{"program":"cargo","args":[{"z":2,"a":1},"--version"]}"#,
        )
        .unwrap();
        let before = left.to_string();
        let right: Value = serde_json::from_str(
            r#"{"args":[{"a":1,"z":2},"--version"],"program":"cargo"}"#,
        )
        .unwrap();
        assert_eq!(sorted(&left).to_string(), sorted(&right).to_string());
        assert_eq!(left.to_string(), before);
        assert_eq!(sorted(&left)["args"][1], "--version");
    }
}
