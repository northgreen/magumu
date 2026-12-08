//! 交互运行数据的唯一渲染器；时间和语言只进入尾部数据段。
pub use magumu_session_api::runtime_prompt::RuntimePrompt;
use std::time::SystemTime;

/// 与公共静态规范独立的编译内嵌实时数据模板。
pub const TEMPLATE: &str = include_str!("../prompts/runtime-context.md");

impl RuntimePromptExt for RuntimePrompt {
    /// 时钟由边缘传入，测试可固定时间，无需修改进程环境。
    fn at(time: SystemTime) -> Self {
        Self {
            time: utc_date(time),
            workspace: String::new(),
            language: "zh-CN".into(),
            model: None,
            provider: "unknown".into(),
            tools: Vec::new(),
        }
    }

    /// 单次扫描编译内嵌模板；槽位值按 JSON 字符串编码，绝不递归展开。
    fn render(&self, execution: &str) -> String {
        let tools = self.tools.join(", ");
        let slots = [
            ("time", self.time.as_str()),
            ("workspace", self.workspace.as_str()),
            ("language", self.language.as_str()),
            (
                "model",
                self.model
                    .as_deref()
                    .unwrap_or("宿主未知，模型由执行后端管理"),
            ),
            ("provider", self.provider.as_str()),
            ("tools", tools.as_str()),
            ("execution", execution),
        ];
        render_slots(TEMPLATE, &slots)
    }
}

fn utc_date(time: SystemTime) -> String {
    // HTTP-date布局固定为ASCII，沿用已有公历和闰年转换。
    let date = magumu_model::edge::http_date(time);
    let month = match &date[8..11] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => unreachable!("HTTP-date month"),
    };
    format!("{}-{month:02}-{}", &date[12..16], &date[5..7])
}

fn render_slots(template: &str, slots: &[(&str, &str)]) -> String {
    let mut remaining = template;
    let mut output = String::new();
    while let Some((before, after)) = remaining.split_once("{{") {
        output.push_str(before);
        let (name, rest) =
            after.split_once("}}").expect("embedded slot terminator");
        let value = slots
            .iter()
            .find(|(key, _)| *key == name)
            .expect("embedded slot declaration")
            .1;
        output.push_str(&serde_json::to_string(value).expect("string encodes"));
        remaining = rest;
    }
    output.push_str(remaining);
    output
}

/// 远端 ID 的确定文件名。斜杠、点、百分号和 UTF-8 字节均做百分号编码。
/// 大写字母也编码，防止大小写折叠文件系统混淆两个不同 ID。
pub fn model_filename(model: &str) -> String {
    use std::fmt::Write;
    let mut name = String::new();
    for byte in model.bytes() {
        if byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'-' | b'_')
        {
            name.push(char::from(byte));
        } else {
            write!(name, "%{byte:02X}").expect("string write");
        }
    }
    if matches!(name.as_str(), "con" | "prn" | "aux" | "nul")
        || (name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
    {
        let byte = name.as_bytes()[0];
        name.replace_range(..1, &format!("%{byte:02X}"));
    }
    // 常见文件系统单段上限为255字节；长ID保留编码前缀和完整摘要。
    if name.len() > 230 {
        use sha2::{Digest, Sha256};
        name.truncate(160);
        write!(name, "--{:x}", Sha256::digest(model.as_bytes()))
            .expect("string write");
    }
    name.push_str(".md");
    name
}

/// 内置层严格按完整远端 ID 选择，未知身份保持空层。
pub fn model_section(model: &str) -> Option<crate::InstructionSection> {
    let text = match model {
        "gpt-4.1" => include_str!("../prompts/models/gpt-4%2E1.md"),
        "claude-sonnet-4-5" => {
            include_str!("../prompts/models/claude-sonnet-4-5.md")
        }
        "deepseek-reasoner" => {
            include_str!("../prompts/models/deepseek-reasoner.md")
        }
        _ => return None,
    };
    Some(crate::InstructionSection {
        source: format!("embedded:model-prompts/{}", model_filename(model)),
        digest: crate::instructions::text_digest(text),
        text: text.into(),
    })
}

/// 运行数据的纯渲染与 UTC 日期算法。
pub trait RuntimePromptExt {
    /// 以传入时钟冻结当天日期。
    fn at(time: SystemTime) -> Self;
    /// 将冻结数据渲染到请求尾部。
    fn render(&self, execution: &str) -> String;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PromptInstructionsExt;
    use proptest::prelude::*;

    fn slot_value() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop_oneof![
                Just('\0'),
                Just('\n'),
                Just('\r'),
                Just('{'),
                Just('}'),
                any::<char>()
            ],
            0..128,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn utc_date_has_iso_shape_and_day_precision(
            day in 0_u64..2_932_896,
            seconds in 0_u64..86_400,
        ) {
            let midnight = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(day * 86_400);
            let date = RuntimePrompt::at(midnight).time;
            prop_assert_eq!(date.len(), 10);
            prop_assert_eq!(&date[4..5], "-");
            prop_assert_eq!(&date[7..8], "-");
            let valid = date.bytes().enumerate().all(|(index, byte)| {
                matches!(index, 4 | 7) || byte.is_ascii_digit()
            });
            prop_assert!(valid, "日期只包含数字与连字符");
            prop_assert_eq!(RuntimePrompt::at(
                midnight + std::time::Duration::from_secs(seconds)
            ).time, date);
        }

        #[test]
        fn filename_is_single_component(id in ".{1,64}") {
            let name = model_filename(&id);
            let components = std::path::Path::new(&name).components().count();
            prop_assert_eq!(components, 1);
            prop_assert!(!name.contains('/') && !name.contains('\\'));
            prop_assert!(name.ends_with(".md"));
            prop_assert!(name.len() <= 255);
        }

        #[test]
        fn slot_values_are_literal(value in slot_value()) {
            let rendered = render_slots("{{value}}", &[("value", &value)]);
            let decoded: String = serde_json::from_str(&rendered).unwrap();
            prop_assert_eq!(decoded, value);
        }

        #[test]
        fn filenames_are_injective(a in ".{1,32}", b in ".{1,32}") {
            prop_assert_eq!(model_filename(&a) == model_filename(&b), a == b);
            prop_assert_eq!(model_filename(&a)
                .eq_ignore_ascii_case(&model_filename(&b)), a == b);
        }
    }

    #[test]
    fn utc_date_tracks_calendar_boundaries() {
        for (input, expected) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", "1970-01-01"),
            ("Thu, 29 Feb 2024 23:59:59 GMT", "2024-02-29"),
            ("Mon, 30 Nov 2026 23:59:59 GMT", "2026-11-30"),
            ("Tue, 01 Dec 2026 00:00:00 GMT", "2026-12-01"),
        ] {
            let time = magumu_model::edge::parse_http_date(input).unwrap();
            assert_eq!(RuntimePrompt::at(time).time, expected);
        }
    }

    #[test]
    fn brace_and_control_values_cannot_create_slots() {
        let value = "{{model}}\n\u{001b}[0m\r";
        assert_eq!(
            render_slots("{{value}}", &[("value", value)]),
            serde_json::to_string(value).unwrap()
        );
        assert!(model_section("gpt-4.1").is_some());
        assert!(model_section("gpt-4.1-unknown").is_none());
        assert!(model_section("proxy/gpt-4.1").is_none());
    }

    #[test]
    fn realtime_changes_leave_stable_system_and_sources_untouched() {
        let mut runtime = RuntimePrompt::at(std::time::UNIX_EPOCH);
        runtime.model = Some("gpt-4.1".into());
        runtime.provider = "first".into();
        let mut prompt = crate::PromptInstructions::interactive("role");
        prompt.bind_runtime(runtime.clone());
        let system = prompt.assemble();
        let sources = prompt.sources();
        let live = prompt.render_runtime("execution");
        runtime.time = "later".into();
        runtime.language = "en-US".into();
        runtime.provider = "second".into();
        prompt.bind_runtime(runtime);
        assert_eq!(prompt.assemble(), system);
        assert_eq!(prompt.sources(), sources);
        assert_ne!(prompt.render_runtime("execution"), live);
    }
}
