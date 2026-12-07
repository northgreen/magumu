//! URL与HTTP日期的纯边缘转换；调用者保留授权决策及业务错误投影。
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 解析 URL 并返回其 ASCII 来源表示；URL 解析失败时为 `None`。
pub fn origin(endpoint: &str) -> Option<String> {
    reqwest::Url::parse(endpoint)
        .ok()
        .map(|url| url.origin().ascii_serialization())
}
/// 判断 URL 是否可解析且使用 HTTP 或 HTTPS 协议。
pub fn is_http(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}
/// 检查模型端点为 HTTP(S) URL，且查询、片段与用户凭据均为空。
pub fn model_endpoint(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}
/// 判断字符串是否恰为 HTTP(S) 来源的规范 ASCII 表示且无用户凭据。
pub fn is_origin(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.origin().ascii_serialization() == endpoint
    })
}
/// 检查 URL 来源精确命中 `origins` 且无用户凭据。
/// `fragment` 为真时允许片段；协议限制由调用方另行检查。
pub fn allowed_endpoint(
    endpoint: &str,
    origins: &[String],
    fragment: bool,
) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        origins.contains(&url.origin().ascii_serialization())
            && url.username().is_empty()
            && url.password().is_none()
            && (fragment || url.fragment().is_none())
    })
}
/// 将文件 URL 转为本机路径；解析或平台路径转换失败时为 `None`。
pub fn file_path(uri: &str) -> Option<PathBuf> {
    reqwest::Url::parse(uri).ok()?.to_file_path().ok()
}
/// 将本机路径编码为文件 URL；路径无法表示为文件 URL 时为 `None`。
pub fn file_uri(path: &Path) -> Option<String> {
    reqwest::Url::from_file_path(path).ok().map(Into::into)
}
/// 将系统时间格式化为 HTTP 日期头使用的文本。
pub fn http_date(time: SystemTime) -> String {
    httpdate::fmt_http_date(time)
}
/// 解析 HTTP 日期文本；格式无效时返回 `None`。
pub fn parse_http_date(value: &str) -> Option<SystemTime> {
    httpdate::parse_http_date(value).ok()
}
