//! 有界 OpenAI models HTTP codec；Chat/Responses 共用，不发生成请求。
//! HTTP 错误只返回固定说明，绝不转发响应 URL、头或错误正文。
use super::{Candidate, Candidates, protocol::Request};
use crate::{Error, ModelTimeoutPhase as Phase, Result};
use reqwest::{Client, Response, Url};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime},
};

/// 解析完整发现地址，拒绝 URL 中的凭据与 fragment；不输出输入内容。
pub fn endpoint(value: &str) -> Result<Url> {
    let url = Url::parse(value).map_err(|_| invalid("发现地址无效"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid("发现地址须为无内嵌凭据的HTTP(S)地址"));
    }
    Ok(url)
}
fn invalid(message: &str) -> Error {
    Error::Configuration(message.into())
}
fn protocol(message: &str) -> Error {
    Error::Protocol(message.into())
}
fn transport(error: reqwest::Error, phase: Phase) -> Error {
    Error::ModelTransport {
        phase: if error.is_connect() {
            Phase::Connect
        } else {
            phase
        },
    }
}
fn client(request: &Request) -> Result<Client> {
    let mut builder =
        Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(ms) = request.timeouts.connect_ms {
        builder = builder.connect_timeout(Duration::from_millis(ms));
    }
    builder
        .build()
        .map_err(|_| invalid("发现HTTP客户端创建失败"))
}
/// 一次遍历。总字节与条目计数包含重复页；失败不返回不完整列表。
pub async fn discover(request: Request) -> Result<Candidates> {
    discover_audited(request, None, None).await
}
pub(crate) async fn discover_audited(
    request: Request,
    audit: Option<&crate::network_audit::Client>,
    cancel: Option<&crate::components::control::CancellationServiceClient>,
) -> Result<Candidates> {
    if let Some(control) = cancel {
        return crate::credentials::http::controlled(
            control,
            |cancel| async move {
                discover_with_cancel(request, audit, &cancel).await
            },
        )
        .await;
    }
    discover_with_cancel(
        request,
        audit,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
}
async fn discover_with_cancel(
    request: Request,
    audit: Option<&crate::network_audit::Client>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Candidates> {
    request.settings.validate()?;
    request.timeouts.validate()?;
    let first = endpoint(&request.settings.endpoint)?;
    let client = client(&request)?;
    let credentials = crate::credentials::Credentials::shared(
        &request.provider,
        &request.provider_endpoint,
        request.api_key_env.clone(),
        request.api_key.clone(),
    )?;
    let mut traversal = Traversal::default();
    let mut next = Some(first.clone());
    while let Some(url) = next.take() {
        if traversal.pages >= request.settings.max_pages {
            return Err(protocol("发现页数超过限额"));
        }
        if !traversal.urls.insert(url.as_str().to_owned()) {
            return Err(protocol("发现分页循环"));
        }
        let page = crate::network_audit::observe(
            audit,
            crate::network_audit::Purpose::Discovery,
            url.as_str(),
            |meter| {
                let client = &client;
                let request = &request;
                let credentials = &credentials;
                let url = url.clone();
                let total = &mut traversal.bytes;
                async move {
                    let key = credentials.get(cancel).await?;
                    let operation = async {
                        let response =
                            send(client, url, key.as_deref(), request, &meter)
                                .await?;
                        read_page(response, request, total, &meter).await
                    };
                    crate::credentials::http::cancelled(cancel, operation).await
                }
            },
        )
        .await?;
        traversal.pages += 1;
        next = page.next(&url, &first)?;
        traversal.append(page, request.settings.max_entries)?;
    }
    Ok(Candidates {
        models: traversal.models,
        pages: traversal.pages,
    })
}
#[derive(Default)]
struct Traversal {
    bytes: usize,
    entries: usize,
    pages: u32,
    urls: BTreeSet<String>,
    ids: BTreeSet<String>,
    models: Vec<Candidate>,
}
impl Traversal {
    fn append(&mut self, page: Page, limit: u32) -> Result<()> {
        self.entries += page.data.len();
        if self.entries > limit as usize {
            return Err(protocol("发现条目超过限额"));
        }
        for item in page.data {
            if item.id.trim().is_empty()
                || item.id.len() > 256
                || item.id.chars().any(char::is_control)
            {
                return Err(protocol("发现模型ID无效"));
            }
            if self.ids.insert(item.id.clone()) {
                self.models.push(Candidate { id: item.id });
            }
        }
        Ok(())
    }
}
async fn send(
    client: &Client,
    url: Url,
    key: Option<&str>,
    request: &Request,
    meter: &crate::network_audit::Meter,
) -> Result<Response> {
    let builder = crate::credentials::http::authorize(client.get(url), key)?;
    meter.sending(&builder);
    let response = crate::model_timeouts::wait(
        request.timeouts.response_headers_ms,
        Phase::ResponseHeaders,
        builder.send(),
    )
    .await?
    .map_err(|error| transport(error, Phase::ResponseHeaders))?;
    meter.headers(response.status().as_u16());
    if response.status().is_redirection() {
        return Err(protocol("发现默认拒绝重定向"));
    }
    if !response.status().is_success() {
        return Err(Error::ModelHttp {
            code: None,
            status: response.status().as_u16(),
            message: "模型发现HTTP拒绝".into(),
            retry_after_ms: retry_after(&response),
        });
    }
    Ok(response)
}
fn retry_after(response: &Response) -> Option<u64> {
    let value = response.headers().get(reqwest::header::RETRY_AFTER)?;
    let text = value.to_str().ok()?;
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(seconds.saturating_mul(1000));
    }
    let date = httpdate::parse_http_date(text).ok()?;
    Some(
        date.duration_since(SystemTime::now())
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64,
    )
}
async fn read_page(
    mut response: Response,
    request: &Request,
    total: &mut usize,
    meter: &crate::network_audit::Meter,
) -> Result<Page> {
    let limit = request.settings.max_bytes as usize;
    if response
        .content_length()
        .is_some_and(|n| n > (limit - *total) as u64)
    {
        return Err(protocol("发现响应字节超过限额"));
    }
    let mut body = Vec::new();
    loop {
        let chunk = crate::model_timeouts::wait(
            request.timeouts.read_idle_ms,
            Phase::ResponseBody,
            response.chunk(),
        )
        .await?
        .map_err(|error| transport(error, Phase::ResponseBody))?;
        let Some(chunk) = chunk else { break };
        meter.chunk(chunk.len());
        if chunk.len() > limit - *total {
            return Err(protocol("发现响应字节超过限额"));
        }
        *total += chunk.len();
        body.extend_from_slice(&chunk);
    }
    meter
        .json(crate::network_audit::Direction::Response, &body)
        .await;
    serde_json::from_slice(&body).map_err(|_| protocol("发现响应JSON无效"))
}
#[derive(Deserialize)]
struct Item {
    id: String,
}
#[derive(Deserialize)]
struct Page {
    data: Vec<Item>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    last_id: Option<String>,
    #[serde(default)]
    next_page: Option<String>,
}
impl Page {
    fn next(&self, current: &Url, first: &Url) -> Result<Option<Url>> {
        if let Some(next) = self.next_page.as_ref().filter(|v| !v.is_empty()) {
            let url = current
                .join(next)
                .map_err(|_| protocol("发现分页地址无效"))?;
            endpoint(url.as_str())?;
            if url.origin() != first.origin() {
                return Err(protocol("发现默认拒绝跨源分页"));
            }
            return Ok(Some(url));
        }
        if !self.has_more {
            return Ok(None);
        }
        let cursor = self
            .last_id
            .as_deref()
            .or_else(|| self.data.last().map(|item| item.id.as_str()))
            .ok_or_else(|| protocol("发现后续页缺少游标"))?;
        if cursor.len() > 256 || cursor.is_empty() {
            return Err(protocol("发现分页游标无效"));
        }
        let mut next = first.clone();
        let pairs: Vec<(String, String)> = first
            .query_pairs()
            .filter(|(key, _)| key != "after")
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        next.set_query(None);
        next.query_pairs_mut()
            .extend_pairs(pairs)
            .append_pair("after", cursor);
        Ok(Some(next))
    }
}
