//! 排版任务在阻塞计算池执行；UI只取得拥有型缓存，不持有Desktop借用等待CPU工作
use super::*;
use std::{
    collections::VecDeque,
    sync::Arc,
    sync::{Mutex, OnceLock},
};
struct Entry {
    source: String,
    live: bool,
    blocks: Arc<Vec<NativeBlock>>,
}
static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
fn cache() -> &'static Mutex<VecDeque<Entry>> {
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}
fn known(source: &str, live: bool) -> bool {
    cache()
        .lock()
        .expect("markdown cache")
        .iter()
        .any(|entry| entry.live == live && entry.source == source)
}
/// 等待中的新正文先安全显示原文；缓存未命中绝不在收键线程解析
pub(crate) fn ready(source: &str, live: bool) -> Arc<Vec<NativeBlock>> {
    if source.len() > 8_388_608 {
        return vec![NativeBlock {
            lines: vec![Line::raw("显示内容超过8MiB；原文仍保存在会话记录中")].into(),
            ..Default::default()
        }]
        .into();
    }
    if let Some(entry) = cache()
        .lock()
        .expect("markdown cache")
        .iter()
        .find(|entry| entry.live == live && entry.source == source)
    {
        return entry.blocks.clone();
    }
    vec![NativeBlock {
        lines: source
            .lines()
            .map(|line| Line::raw(safe(line)))
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    }]
    .into()
}
/// sources只包含当前可见会话的变更后缀；缓存最多256份且原文合计不超过8MiB
pub(crate) async fn prepare(sources: Vec<(String, bool)>) -> next_agent::Result<()> {
    let missing = sources
        .into_iter()
        .filter(|(source, live)| !known(source, *live))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        for (source, live) in missing {
            if source.len() > 8_388_608 {
                continue;
            }
            if known(&source, live) {
                continue;
            }
            let blocks = render_mode(&source, live);
            let mut entries = cache().lock().expect("markdown cache");
            while entries.len() >= 256
                || entries
                    .iter()
                    .map(|entry| entry.source.len())
                    .sum::<usize>()
                    + source.len()
                    > 8_388_608
            {
                if entries.pop_front().is_none() {
                    break;
                }
            }
            entries.push_back(Entry {
                source,
                live,
                blocks: blocks.into(),
            });
        }
    })
    .await
    .map_err(|error| next_agent::Error::Protocol(format!("Markdown排版任务失败：{error}")))
}
