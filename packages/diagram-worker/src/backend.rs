//! 同步 CPU 布局在独立 worker 内运行；输入先限额，结果再按真实显示列检查
//! 不负责抢占或子进程回收；硬超时由宿主 kill+wait 完成
use super::{Failure, Reply, Request, validate, validate_grid};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// 单码点宽字直接交给上游；复合字素使用等显示宽度的单码点占位
/// 占位不在源码出现，且每种字素复用身份，避免改变Unicode节点引用
fn protect_graphemes(source: &str) -> (String, Vec<(String, String)>) {
    let mut encoded = String::new();
    let mut substitutions = Vec::new();
    let mut tokens = std::collections::BTreeMap::<String, String>::new();
    let mut nonce = 0u32;
    for grapheme in source.graphemes(true) {
        if grapheme.is_ascii()
            || grapheme.chars().count() == 1
                && grapheme.chars().next().is_some_and(char::is_alphanumeric)
        {
            encoded.push_str(grapheme);
            continue;
        }
        let run = grapheme.to_owned();
        // 相同Unicode标识符必须复用占位，否则重复引用会变成不同节点
        if let Some(token) = tokens.get(&run) {
            encoded.push_str(token);
            continue;
        }
        let token = loop {
            let base = if run.width() == 2 { 0x20000 } else { 0x100 };
            let character = char::from_u32(base + nonce)
                .expect("8192字节源码不可能耗尽占位区");
            nonce += 1;
            let token = character.to_string();
            // 字母占位也可用在上游要求标识符的位置；PUA不满足此约束
            if character.is_alphabetic()
                && token.width() == run.width()
                && !source.contains(&token)
            {
                break token;
            }
        };
        let replacement = run.clone();
        tokens.insert(run, token.clone());
        encoded.push_str(&token);
        substitutions.push((token, replacement));
    }
    (encoded, substitutions)
}

/// 在当前线程有界布局并恢复 Unicode 字素，所有失败均返回无部分网格的 Reply
///
/// 调用方须放在独立 worker：函数只在布局返回后检查耗时，不提供抢占取消。
/// 后端 panic 和警告分别映射为 Backend 与 InvalidSource，不吞成部分成功
pub fn render_in_worker(request: &Request) -> Reply {
    if let Err(failure) = validate(request) {
        return Reply::failed(
            request,
            failure,
            "Mermaid输入或预算不受支持，保留源码",
        );
    }
    let now = std::time::Instant::now();
    // 孤立的零宽字素不能独立占终端单元格；明确拒绝，不能还原后列漂移
    if request
        .source
        .graphemes(true)
        .any(|g| !g.is_ascii() && !(1..=2).contains(&g.width()))
    {
        return Reply::failed(
            request,
            Failure::InvalidSource,
            "Mermaid含不支持显示宽度的字素",
        );
    }
    let (encoded, substitutions) = protect_graphemes(&request.source);
    let result =
        std::panic::catch_unwind(|| super::diagnostics::render(&encoded));
    let mut text = match result {
        Ok(Ok(text)) => text,
        Ok(Err(failure)) => {
            return Reply::failed(
                request,
                failure,
                "Mermaid语法或显示网格无法布局",
            );
        }
        Err(_) => {
            return Reply::failed(
                request,
                Failure::Backend,
                "Mermaid后端布局失败",
            );
        }
    };
    if now.elapsed().as_millis() > request.options.timeout_ms as u128 {
        return Reply::failed(
            request,
            Failure::Timeout,
            "Mermaid布局超时，保留源码",
        );
    }
    for (token, replacement) in substitutions {
        text = text.replace(&token, &replacement);
    }
    validate_grid(request, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_source_disjoint_and_display_width_preserving() {
        let source = "flowchart LR\n 中文👩‍💻éĀ𠀀 --> 中文👩‍💻éĀ𠀀";
        let (mut encoded, substitutions) = protect_graphemes(source);
        assert_eq!(encoded.width(), source.width());
        for (token, glyph) in substitutions {
            assert!(!source.contains(&token));
            assert_eq!(token.width(), glyph.width());
            assert_eq!(encoded.matches(&token).count(), 2);
            encoded = encoded.replace(&token, &glyph);
        }
        assert_eq!(encoded, source);
    }
}
