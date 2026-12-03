//! URL与HTTP日期的纯边缘转换；调用者保留授权决策及业务错误投影。
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn origin(endpoint: &str) -> Option<String> {
    reqwest::Url::parse(endpoint)
        .ok()
        .map(|url| url.origin().ascii_serialization())
}
pub fn is_http(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}
pub fn model_endpoint(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}
pub fn is_origin(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.origin().ascii_serialization() == endpoint
    })
}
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
pub fn file_path(uri: &str) -> Option<PathBuf> {
    reqwest::Url::parse(uri).ok()?.to_file_path().ok()
}
pub fn file_uri(path: &Path) -> Option<String> {
    reqwest::Url::from_file_path(path).ok().map(Into::into)
}
pub fn http_date(time: SystemTime) -> String {
    httpdate::fmt_http_date(time)
}
pub fn parse_http_date(value: &str) -> Option<SystemTime> {
    httpdate::parse_http_date(value).ok()
}
