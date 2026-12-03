//! 工具JSON解码和默认摘要只在结果变化时计算，不能让几MiB输出在每次滚动时重新解析
use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
};
static CACHE: OnceLock<Mutex<VecDeque<(String, String)>>> = OnceLock::new();
fn cache() -> &'static Mutex<VecDeque<(String, String)>> {
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}
pub(super) fn needed(source: &str) -> bool {
    if source.len() > 8_388_608 {
        return false;
    }
    !cache()
        .lock()
        .expect("tool preview cache")
        .iter()
        .any(|(raw, _)| raw == source)
}
pub(super) fn ready(source: &str) -> String {
    cache()
        .lock()
        .expect("tool preview cache")
        .iter()
        .find(|(raw, _)| raw == source)
        .map(|(_, preview)| preview.clone())
        .unwrap_or_else(|| fold(source))
}
pub(super) async fn prepare(
    sources: Vec<String>,
) -> magumu_orchestration::Result<()> {
    if sources.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        for source in sources {
            if source.len() > 8_388_608 {
                continue;
            }
            if !needed(&source) {
                continue;
            }
            let preview = format(&source);
            let mut entries = cache().lock().expect("tool preview cache");
            while entries.len() >= 256
                || entries.iter().map(|(raw, _)| raw.len()).sum::<usize>()
                    + source.len()
                    > 8_388_608
            {
                if entries.pop_front().is_none() {
                    break;
                }
            }
            entries.push_back((source, preview));
        }
    })
    .await
    .map_err(|error| {
        magumu_orchestration::Error::Protocol(format!(
            "工具摘要计算任务失败：{error}"
        ))
    })
}
fn format(source: &str) -> String {
    let parsed = serde_json::from_str::<serde_json::Value>(source).ok();
    let readable = parsed.as_ref().map(|value| {
        let result = value.get("result").unwrap_or(value);
        if result.get("stdout").is_some() || result.get("stderr").is_some() {
            return format!(
                "退出码：{}\nstdout:\n{}\nstderr:\n{}",
                result
                    .get("exit_code")
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "未知".into()),
                result["stdout"].as_str().unwrap_or(""),
                result["stderr"].as_str().unwrap_or("")
            );
        }
        if let Some(text) =
            result.get("content").and_then(|value| value.as_str())
        {
            return text.to_owned();
        }
        serde_json::to_string_pretty(result)
            .unwrap_or_else(|_| source.to_owned())
    });
    fold(readable.as_deref().unwrap_or(source))
}
fn fold(text: &str) -> String {
    let preview = text
        .lines()
        .take(8)
        .map(|line| line.chars().take(200).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    if preview != text {
        format!("{preview}\n[工具输出已折叠 · F5 查看完整记录]")
    } else {
        preview
    }
}
