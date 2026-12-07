//! Smart note只观察显式外部信号；网络必须匹配用户授予的精确origin。
use super::*;
use crate::config::retrieval::ConditionBinding;
use composition_compat::{ExportObject, ObjectRef};
use futures_util::future::LocalBoxFuture;
use knowledge::{
    Condition, ConditionChecker, ConditionObservation, ConditionServiceClient,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// 宿主受限条件检查器；不从模型条件中接受应用、工作区或权限声明
pub struct Conditions {
    /// 共享组件组合根
    pub application: Application,
    /// 宿主授予的文件/Git 观察根
    pub root: std::path::PathBuf,
    /// 检查器的精确工具与 HTTP origin 白名单
    pub bindings: Vec<ConditionBinding>,
}
impl ConditionChecker for Conditions {
    fn check(
        &self,
        condition: Condition,
        cancel: CancellationToken,
    ) -> LocalBoxFuture<'_, knowledge::Result<ConditionObservation>> {
        Box::pin(async move {
            let binding = self
                .bindings
                .iter()
                .find(|binding| binding.checker == condition.checker);
            let default = ConditionBinding {
                checker: "file_exists".into(),
                interface: "builtin".into(),
                tools: vec!["fs.metadata".into()],
                http_origins: vec![],
                timeout_ms: 5000,
                interval_ms: 3_600_000,
            };
            let binding = binding
                .or_else(|| {
                    (condition.checker == "file_exists").then_some(&default)
                })
                .ok_or(knowledge::Error::Denied)?;
            if binding.interface == "builtin"
                && condition.checker == "http_status"
            {
                let stop = cancel.child_token();
                let operation = self.builtin(&condition, binding, stop.clone());
                let deadline = tokio::time::sleep(
                    std::time::Duration::from_millis(binding.timeout_ms),
                );
                tokio::pin!(operation);
                let evidence = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        stop.cancel();
                        let _ = operation.await;
                        return Err(knowledge::Error::Cancelled);
                    },
                    _ = deadline => {
                        stop.cancel();
                        let _ = operation.await;
                        return Err(knowledge::Error::Timeout {
                            operation: "condition".into(),
                            millis: binding.timeout_ms,
                        });
                    },
                    result = &mut operation => result?,
                };
                return Ok(ConditionObservation {
                    evidence,
                    next_check_ms: crate::now_ms()
                        .saturating_add(binding.interval_ms),
                });
            }
            let work = async {
                if binding.interface == "builtin" {
                    let evidence = self
                        .builtin(&condition, binding, cancel.child_token())
                        .await?;
                    Ok(ConditionObservation {
                        evidence,
                        next_check_ms: crate::now_ms()
                            .saturating_add(binding.interval_ms),
                    })
                } else {
                    self.external(condition.clone(), binding).await
                }
            };
            let deadline = std::time::Duration::from_millis(binding.timeout_ms);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(knowledge::Error::Cancelled),
                result = tokio::time::timeout(deadline, work) =>
                    result.map_err(|_| knowledge::Error::Timeout {
                        operation: "condition".into(),
                        millis: binding.timeout_ms,
                    })?,
            }
        })
    }
}
impl Conditions {
    async fn external(
        &self,
        condition: Condition,
        binding: &ConditionBinding,
    ) -> knowledge::Result<ConditionObservation> {
        // 外部组件只接收Condition；其工具能力必须另由组件清单requires显式获授。
        // tools不是可伪造的权限令牌，dispatcher不会给组件任何全权Kernel。
        let before = self
            .application
            .provider(&binding.interface)
            .await
            .map_err(component_error)?;
        let scope = self
            .application
            .scope("knowledge.condition", vec![binding.interface.clone()])
            .await
            .map_err(component_error)?;
        let cancel = CancellationToken::new();
        let guard = CancelCondition(cancel.clone());
        let control =
            Rc::new(knowledge::ConditionCancellation { token: cancel })
                .export(&self.application.executor(), scope.context())
                .map_err(component_error)?;
        let result = async {
            let object = scope
                .require(&binding.interface)
                .await
                .map_err(component_error)?;
            let identity = object.contract().interface.clone();
            let client = ConditionServiceClient::new_at(
                object,
                scope.context(),
                identity,
            )
            .map_err(component_error)?;
            client
                .check(
                    condition,
                    ObjectRef::new(control).map_err(component_error)?,
                )
                .await
                .map_err(component_error)?
        }
        .await;
        guard.0.cancel();
        let cleanup = scope.close().await.map_err(component_error);
        if self
            .application
            .provider(&binding.interface)
            .await
            .map_err(component_error)?
            != before
        {
            return Err(knowledge::Error::Conflict);
        }
        result.and_then(|value| cleanup.map(|_| value))
    }
    async fn builtin(
        &self,
        condition: &Condition,
        binding: &ConditionBinding,
        cancel: CancellationToken,
    ) -> knowledge::Result<Option<String>> {
        match condition.checker.as_str() {
            "file_exists" => {
                keys(condition, &["path"])?;
                grant(binding, "fs.metadata")?;
                let relative = argument(condition, "path")?;
                if Path::new(relative).is_absolute() {
                    return Err(knowledge::Error::Denied);
                }
                let root = tokio::fs::canonicalize(&self.root)
                    .await
                    .map_err(|_| knowledge::Error::Denied)?;
                let path =
                    match tokio::fs::canonicalize(root.join(relative)).await {
                        Ok(path) => path,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound =>
                        {
                            return Ok(None);
                        }
                        Err(_) => return Err(knowledge::Error::Denied),
                    };
                if !path.starts_with(&root) {
                    return Err(knowledge::Error::Denied);
                }
                let metadata = tokio::fs::metadata(path)
                    .await
                    .map_err(|_| knowledge::Error::Denied)?;
                Ok(metadata
                    .is_file()
                    .then(|| format!("已观测项目文件存在：{relative}")))
            }
            "git_ref" => {
                keys(condition, &["reference", "oid"])?;
                grant(binding, "git.read")?;
                let reference = argument(condition, "reference")?;
                let expected = argument(condition, "oid")?;
                if !matches!(expected.len(), 40 | 64)
                    || !expected.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(knowledge::Error::Invalid("Git条件oid".into()));
                }
                let mut child = tokio::process::Command::new("git")
                    .arg("-C")
                    .arg(&self.root)
                    .args(["rev-parse", "--verify", "--end-of-options"])
                    .arg(format!("{reference}^{{commit}}"))
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|_| {
                        knowledge::Error::Invalid("Git不可用".into())
                    })?;
                let mut bytes = Vec::new();
                child
                    .stdout
                    .take()
                    .ok_or(knowledge::Error::Cancelled)?
                    .take(129)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|_| knowledge::Error::Cancelled)?;
                if bytes.len() > 128 {
                    return Err(knowledge::Error::Invalid(
                        "Git条件输出过大".into(),
                    ));
                }
                let success = child
                    .wait()
                    .await
                    .map_err(|_| knowledge::Error::Cancelled)?
                    .success();
                Ok((success
                    && String::from_utf8_lossy(&bytes).trim() == expected)
                    .then(|| format!("Git引用{reference}已指向{expected}")))
            }
            "http_status" => {
                keys(condition, &["url", "status"])?;
                grant(binding, "http.head")?;
                let endpoint = argument(condition, "url")?;
                if magumu_model::edge::origin(endpoint).is_none() {
                    return Err(knowledge::Error::Invalid(
                        "HTTP条件URL".into(),
                    ));
                }
                if !magumu_model::edge::allowed_endpoint(
                    endpoint,
                    &binding.http_origins,
                    false,
                ) {
                    return Err(knowledge::Error::Denied);
                }
                let status: u16 =
                    argument(condition, "status")?.parse().map_err(|_| {
                        knowledge::Error::Invalid("HTTP条件status".into())
                    })?;
                if !(100..=599).contains(&status) {
                    return Err(knowledge::Error::Invalid(
                        "HTTP条件status范围".into(),
                    ));
                }
                let request = magumu_model::service::HttpRequest::Head {
                    endpoint: endpoint.into(),
                    origins: binding.http_origins.clone(),
                };
                let response = crate::model_bridge::http::request(
                    &self.application,
                    &[],
                    None,
                    request,
                    cancel,
                    None,
                    Into::into,
                )
                .await
                .map_err(|error| match error {
                    Error::Cancelled => knowledge::Error::Cancelled,
                    Error::Configuration(_) => {
                        knowledge::Error::Invalid("HTTP客户端".into())
                    }
                    _ => knowledge::Error::Invalid("HTTP条件传输失败".into()),
                })?;
                Ok((response.status == status)
                    .then(|| format!("受限HTTP HEAD已观测状态{status}")))
            }
            _ => Err(knowledge::Error::Invalid(
                "未知内置condition checker".into(),
            )),
        }
    }
}
struct CancelCondition(CancellationToken);
impl Drop for CancelCondition {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
fn grant(binding: &ConditionBinding, tool: &str) -> knowledge::Result<()> {
    if binding.tools.iter().any(|name| name == tool) {
        Ok(())
    } else {
        Err(knowledge::Error::Denied)
    }
}
fn keys(condition: &Condition, expected: &[&str]) -> knowledge::Result<()> {
    if condition.arguments.len() != expected.len()
        || expected
            .iter()
            .any(|key| !condition.arguments.contains_key(*key))
    {
        return Err(knowledge::Error::Invalid(
            "condition参数集合不匹配".into(),
        ));
    }
    Ok(())
}
fn argument<'a>(
    condition: &'a Condition,
    key: &str,
) -> knowledge::Result<&'a str> {
    condition
        .arguments
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| knowledge::Error::Invalid(format!("condition缺少{key}")))
}
fn component_error(error: impl std::fmt::Display) -> knowledge::Error {
    knowledge::Error::Invalid(format!("condition组件：{error}"))
}
