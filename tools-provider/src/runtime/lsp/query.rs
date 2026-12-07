//! 查询结果绑定磁盘摘要，所有返回URI再经过受管路径能力。
use super::{Failure, fail, session};
use crate::{Error, Result, runtime::ToolContext};
use serde_json::{Value, json};
use std::path::Path;

pub(super) async fn query(
    session: &mut session::Session,
    path: &Path,
    context: &ToolContext,
    language: &str,
    method: &str,
    provider: &str,
    args: &Value,
) -> Result<Value> {
    if !provider.is_empty() {
        let capability = &session.capabilities[provider];
        if capability != true && !capability.is_object() {
            return Err(fail(Failure::Unsupported));
        }
    }
    let document = session.sync(path, language).await?;
    let uri = session::uri(path)?;
    let result = if method == "textDocument/diagnostic" {
        session.diagnostics(&uri, document.version).await?
    } else {
        let mut params = json!({"textDocument":{"uri":uri}});
        if method != "textDocument/documentSymbol" {
            let line = args["line"].as_u64().ok_or_else(|| {
                Error::InvalidArguments("line is required".into())
            })?;
            let character = args["character"].as_u64().ok_or_else(|| {
                Error::InvalidArguments("character is required".into())
            })?;
            validate_position(path, line, character).await?;
            params["position"] = json!({"line":line,"character":character});
        }
        if method == "textDocument/references" {
            params["context"] = json!({"includeDeclaration":true});
        }
        session.query(method, params).await?
    };
    let actual = session::digest(&session::disk(path).await?);
    if actual != document.digest {
        return Err(Error::SourceChanged {
            expected: document.digest,
            actual,
        });
    }
    authorize_result(&result, context).await?;
    Ok(json!({"uri":uri, "version":document.version,
        "sha256":document.digest,"position_encoding":"utf-16",
        "result":result}))
}
async fn validate_position(
    path: &Path,
    line: u64,
    character: u64,
) -> Result<()> {
    let text = session::disk(path).await?;
    let line = usize::try_from(line)
        .ok()
        .and_then(|index| text.split('\n').nth(index))
        .ok_or_else(|| {
            Error::InvalidArguments("line outside document".into())
        })?;
    let mut offset = 0;
    for scalar in line.trim_end_matches('\r').chars() {
        if offset == character {
            return Ok(());
        }
        offset += scalar.len_utf16() as u64;
    }
    if offset == character {
        return Ok(());
    }
    Err(Error::InvalidArguments(
        "character splits UTF-16 scalar or exceeds line".into(),
    ))
}
async fn authorize_result(value: &Value, context: &ToolContext) -> Result<()> {
    let mut stack = vec![value];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(object) => {
                for (key, value) in object {
                    if matches!(key.as_str(), "uri" | "targetUri") {
                        let uri = value
                            .as_str()
                            .and_then(|value| url::Url::parse(value).ok())
                            .ok_or_else(|| fail(Failure::Uri))?;
                        let path = uri
                            .to_file_path()
                            .map_err(|_| fail(Failure::Uri))?;
                        let path =
                            path.to_str().ok_or_else(|| fail(Failure::Uri))?;
                        context.resolve(path.into(), false).await?;
                    } else {
                        stack.push(value);
                    }
                }
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    Ok(())
}
