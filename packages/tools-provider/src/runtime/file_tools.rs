//! 内置工具装配与文件副作用；执行入口由Directory受管发布。
use super::directory_listing::DirectoryListing;
use super::{AttachmentStore, Directory, Registration, Tool, ToolContext};
use super::{file_read, file_read_index::LineIndex, file_search};
use crate::{Error, Result, ToolOutput};
use composition_compat::LocalFuture;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

impl Directory {
    /// 独立宿主入口，登记时创建一次自有预算。
    /// 生产装配使用 `builtins_with_compute` 共享应用预算。
    pub fn builtins(
        &self,
        store: AttachmentStore,
    ) -> Result<Vec<Registration>> {
        let compute =
            composition_host::compute::ComputePool::new(2, 16, 16, 67_108_864)?;
        self.builtins_with_compute(store, compute)
    }

    /// 使用应用共享的计算预算登记内置工具，回执由宿主持有。
    pub fn builtins_with_compute(
        &self,
        store: AttachmentStore,
        compute: composition_host::compute::ComputePool,
    ) -> Result<Vec<Registration>> {
        self.builtins_with_listing(store, compute, DirectoryListing::Direct)
    }

    pub(super) fn builtins_with_listing(
        &self,
        store: AttachmentStore,
        compute: composition_host::compute::ComputePool,
        listing: DirectoryListing,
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
                    compute: compute.clone(),
                    listing: listing.clone(),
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
    compute: composition_host::compute::ComputePool,
    listing: DirectoryListing,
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
        let compute = self.compute.clone();
        let listing = self.listing.clone();
        Box::pin(async move {
            ctx.cancelled()?;
            match name.as_str() {
                "fs.read" => {
                    file_read::read(ctx, args, store, index, compute).await
                }
                "fs.search" => {
                    ToolContext::output(file_search::search(&ctx, args).await?)
                }
                "process.exec" => ToolContext::output(
                    super::process::execute(ctx, args).await?,
                ),
                "fs.list" => {
                    let path = args["path"].as_str().unwrap_or("").into();
                    let entries = listing.list(&ctx, path).await?;
                    ToolContext::output(json!({"entries": entries}))
                }
                "fs.patch" => ToolContext::output(patch(&ctx, args).await?),
                _ => Err(Error::ToolUnavailable(name)),
            }
        })
    }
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
