//! 内置工具装配与文件副作用；执行入口由Directory受管发布。
use super::{AttachmentStore, Directory, Registration, Tool, ToolContext};
use super::{file_read, file_read_index::LineIndex, file_search};
use crate::{Error, Result, ToolOutput};
use composition_compat::LocalFuture;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

impl Directory {
    /// 必须传入app唯一附件实例，回执由宿主持有。
    pub fn builtins(
        &self,
        store: AttachmentStore,
    ) -> Result<Vec<Registration>> {
        let mut registrations = Vec::new();
        for spec in crate::builtin::specs() {
            let name = spec.name.clone();
            registrations.push(self.register(
                spec,
                Builtin {
                    name: name.clone(),
                    store: store.clone(),
                    index: Rc::default(),
                },
            )?);
            self.mark_builtin_read(&name);
        }
        Ok(registrations)
    }
}
struct Builtin {
    name: String,
    store: AttachmentStore,
    index: Rc<RefCell<LineIndex>>,
}
impl Tool for Builtin {
    fn execute(
        &self,
        ctx: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let name = self.name.clone();
        let store = self.store.clone();
        let index = self.index.clone();
        Box::pin(async move {
            ctx.cancelled()?;
            match name.as_str() {
                "fs.read" => file_read::read(ctx, args, store, index).await,
                "fs.search" => {
                    ToolContext::output(file_search::search(&ctx, args).await?)
                }
                "process.exec" => ToolContext::output(
                    super::process::execute(ctx, args).await?,
                ),
                "fs.list" => ToolContext::output(list(&ctx, args).await?),
                "fs.patch" => ToolContext::output(patch(&ctx, args).await?),
                _ => Err(Error::ToolUnavailable(name)),
            }
        })
    }
}
async fn list(ctx: &ToolContext, args: Value) -> Result<Value> {
    let path = ctx
        .resolve(args["path"].as_str().unwrap_or("").into(), false)
        .await?;
    let mut dir = tokio::fs::read_dir(path).await?;
    let mut entries = Vec::new();
    while let Some(entry) = dir.next_entry().await? {
        ctx.cancelled()?;
        if entries.len() >= 4096 {
            return Err(Error::Io("directory exceeds 4096 entries".into()));
        }
        entries.push(entry.file_name().to_string_lossy().into_owned());
    }
    entries.sort();
    Ok(json!({"entries": entries}))
}
async fn patch(ctx: &ToolContext, args: Value) -> Result<Value> {
    let path = ctx
        .resolve(args["path"].as_str().unwrap_or("").into(), true)
        .await?;
    let expected = args["expected"].as_str().unwrap_or("");
    let actual = if path.exists() {
        tokio::fs::read_to_string(&path).await?
    } else {
        String::new()
    };
    if actual != expected {
        return Err(Error::Conflict {
            expected: hash(expected),
            actual: hash(&actual),
        });
    }
    ctx.cancelled()?;
    let replacement = args["replacement"].as_str().unwrap_or("");
    tokio::fs::write(&path, replacement)
        .await
        .map_err(|error| {
            Error::PartialEffects(format!(
                "write to {} failed after it may have started: \
             {error}; re-read before retrying",
                path.display(),
            ))
        })?;
    Ok(json!({"written": true}))
}
fn hash(text: &str) -> u64 {
    text.bytes().fold(0, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u64::from(byte))
    })
}
