//! ctx搜索的有界参数解析；日期统一按UTC整日、两端包含。
use crate::{Error, Result};
use serde_json::Value;

/// 只在显式日期范围内排除未知时间，旧历史不虚构创建日期。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DateRange {
    pub from: Option<u64>,
    pub to: Option<u64>,
}
impl DateRange {
    pub fn parse(args: &Value) -> Result<Self> {
        let from = args.get("from").map(|v| date(v, false)).transpose()?;
        let to = args.get("to").map(|v| date(v, true)).transpose()?;
        if from.zip(to).is_some_and(|(from, to)| from > to) {
            return Err(Error::InvalidArguments("from不得晚于to".into()));
        }
        Ok(Self { from, to })
    }
    pub fn contains(self, timestamp: Option<u64>) -> bool {
        if self == Self::default() {
            return true;
        }
        timestamp.is_some_and(|time| {
            let after = self.from.is_none_or(|from| time >= from);
            let before = self.to.is_none_or(|to| time <= to);
            after && before
        })
    }
}
fn date(value: &Value, inclusive_end: bool) -> Result<u64> {
    let invalid = || {
        Error::InvalidArguments(
            concat!(
                "日期须为1970..9999年的有效YYYY-MM-DD",
                "（UTC，两端包含）"
            )
            .into(),
        )
    };
    let text = value.as_str().ok_or_else(invalid)?;
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(invalid());
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(i, b)| i != 4 && i != 7 && !b.is_ascii_digit())
    {
        return Err(invalid());
    }
    let year = text[..4].parse::<u64>().map_err(|_| invalid())?;
    let month = text[5..7].parse::<usize>().map_err(|_| invalid())?;
    let day = text[8..].parse::<u64>().map_err(|_| invalid())?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > months[month - 1]
    {
        return Err(invalid());
    }
    let before = |y: u64| 365 * y + y / 4 - y / 100 + y / 400;
    let prior_months = months[..month - 1].iter().sum::<u64>();
    let days = before(year - 1) - before(1969) + prior_months + day - 1;
    Ok(days * 86_400_000 + if inclusive_end { 86_399_999 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn utc_dates_are_inclusive_and_validate_calendar_days() {
        let range = DateRange::parse(&json!({
            "from":"1970-01-01", "to":"1970-01-01"
        }))
        .unwrap();
        assert!(range.contains(Some(0)));
        assert!(range.contains(Some(86_399_999)));
        assert!(!range.contains(Some(86_400_000)));
        assert!(!range.contains(None));
        for day in [
            "2025-02-29",
            "2024-04-31",
            "2024-13-01",
            "2024-00-01",
            "2024-01-00",
            "２０２４-01-01",
        ] {
            assert!(DateRange::parse(&json!({"from":day})).is_err());
        }
        assert!(DateRange::parse(&json!({"from":"2024-02-29"})).is_ok());
        assert!(
            DateRange::parse(&json!({
                "from":"2024-02-29", "to":"2024-02-28"
            }))
            .is_err()
        );
    }
}
