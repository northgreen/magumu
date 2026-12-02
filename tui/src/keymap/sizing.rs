//! 键位配置预算直接计数，不在组件内部构造JSON封包
use super::config::*;
use crate::components::data_tree::{size, string_size};
fn object(fields: &[(&str, usize)]) -> usize {
    fields
        .iter()
        .fold(2usize, |total, (key, size)| {
            total
                .saturating_add(string_size(key))
                .saturating_add(*size)
                .saturating_add(1)
        })
        .saturating_add(fields.len().saturating_sub(1))
}
fn list<T>(values: &[T], length: impl Fn(&T) -> usize) -> usize {
    values
        .iter()
        .fold(2usize, |n, value| n.saturating_add(length(value)))
        .saturating_add(values.len().saturating_sub(1))
}
fn map<T>(
    values: &std::collections::BTreeMap<String, T>,
    length: impl Fn(&T) -> usize,
) -> usize {
    values
        .iter()
        .fold(2usize, |n, (key, value)| {
            n.saturating_add(string_size(key))
                .saturating_add(length(value))
                .saturating_add(1)
        })
        .saturating_add(values.len().saturating_sub(1))
}
fn optional_text(value: &Option<String>) -> usize {
    value.as_ref().map_or(4, |value| string_size(value))
}
fn optional_bool(value: &Option<bool>) -> usize {
    value.map_or(4, |value| if value { 4 } else { 5 })
}
fn optional_number(value: Option<u64>) -> usize {
    value.map_or(4, |value| value.to_string().len())
}
fn binding(value: &Binding) -> usize {
    let when = object(&[
        ("editable", optional_bool(&value.when.editable)),
        ("modal", optional_bool(&value.when.modal)),
        ("agent", optional_bool(&value.when.agent)),
        ("mode", optional_text(&value.when.mode)),
    ]);
    object(&[
        ("when", when),
        ("version", value.version.to_string().len()),
        ("keys", list(&value.keys, |value| string_size(value))),
        ("action", optional_text(&value.action)),
        ("args", size(&value.args)),
        ("hydra", optional_text(&value.hydra)),
        ("mode", optional_text(&value.mode)),
        ("consume", if value.consume { 4 } else { 5 }),
        ("unbind", if value.unbind { 4 } else { 5 }),
        ("hint", string_size(&value.hint)),
        ("after", optional_text(&value.after)),
    ])
}
pub(super) fn config(value: &Config) -> usize {
    let modes = map(&value.modes, |mode| {
        let input = mode.input.map_or(4, |input| {
            string_size(match input {
                InputBehavior::Text => "text",
                InputBehavior::Ignore => "ignore",
                InputBehavior::Palette => "palette",
            })
        });
        object(&[
            ("input", input),
            ("extends", list(&mode.extends, |value| string_size(value))),
            ("bindings", list(&mode.bindings, binding)),
        ])
    });
    let buffers = list(&value.buffers, |rule| {
        object(&[
            (
                "minor_modes",
                list(&rule.minor_modes, |value| string_size(value)),
            ),
            ("buffer", string_size(&rule.buffer)),
            ("mode", optional_text(&rule.mode)),
            ("bindings", list(&rule.bindings, binding)),
        ])
    });
    let hydras = map(&value.hydras, |hydra| {
        object(&[
            ("title", string_size(&hydra.title)),
            ("scope", string_size(&hydra.scope)),
            ("heads", list(&hydra.heads, binding)),
            ("unknown", string_size(&hydra.unknown)),
            ("timeout_ms", optional_number(hydra.timeout_ms)),
        ])
    });
    object(&[
        (
            "stop_escalation_ms",
            optional_number(value.stop_escalation_ms),
        ),
        (
            "which_key",
            value.which_key.map_or(4, |settings| {
                object(&[
                    ("enabled", if settings.enabled { 4 } else { 5 }),
                    ("delay_ms", settings.delay_ms.to_string().len()),
                    ("width", settings.width.to_string().len()),
                    ("height", settings.height.to_string().len()),
                ])
            }),
        ),
        (
            "scroll",
            value.scroll.map_or(4, |settings| {
                object(&[
                    ("enabled", if settings.enabled { 4 } else { 5 }),
                    (
                        "reduced_motion",
                        if settings.reduced_motion { 4 } else { 5 },
                    ),
                ])
            }),
        ),
        (
            "prefix_timeout_ms",
            optional_number(value.prefix_timeout_ms),
        ),
        ("global", list(&value.global, binding)),
        ("modes", modes),
        ("buffers", buffers),
        ("hydras", hydras),
    ])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counting_matches_external_configuration_encoding() {
        for mut config in [Config::default(), crate::keymap::defaults()] {
            config.scroll =
                Some(crate::configuration::ScrollSettings::default());
            config.global.push(Binding {
                hint: "中文\n\"\\".into(),
                ..Binding::action(&["F2"], "ui.quit")
            });
            assert_eq!(
                self::config(&config),
                serde_json::to_vec(&config).unwrap().len()
            );
        }
    }
}
