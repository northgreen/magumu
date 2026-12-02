//! 有界候选目录的纯匹配策略；位置均为原标签的UTF-8字素范围。
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// 优先级依次为精确、前缀、词边界、子序列；同分保留目录顺序。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Rank(pub u8, pub usize);

/// 返回排序键与标签字素范围；空查询保留全部候选且无高亮。
pub(crate) fn matches(
    query: &str,
    value: &str,
) -> Option<(Rank, Vec<Range<usize>>)> {
    let query = query.trim_start_matches('/').to_lowercase();
    let offset = usize::from(value.starts_with('/'));
    let label = &value[offset..];
    if query.is_empty() {
        return Some((Rank(1, 0), vec![]));
    }
    let units = label.grapheme_indices(true).collect::<Vec<_>>();
    let needle = query.graphemes(true).collect::<Vec<_>>();
    let mut indices = Vec::with_capacity(needle.len());
    let mut next = 0;
    for part in needle {
        let found = (next..units.len())
            .find(|&index| units[index].1.to_lowercase() == part)?;
        indices.push(found);
        next = found + 1;
    }
    let folded = label.to_lowercase();
    let tier = if folded == query {
        0
    } else if folded.starts_with(&query) {
        1
    } else if indices.iter().all(|&index| boundary(&units, index)) {
        2
    } else {
        3
    };
    let gaps = indices.last()? + 1 - indices.len();
    let ranges = indices
        .into_iter()
        .map(|index| {
            let (start, text) = units[index];
            offset + start..offset + start + text.len()
        })
        .collect();
    Some((Rank(tier, if tier < 2 { 0 } else { gaps }), ranges))
}

fn boundary(units: &[(usize, &str)], index: usize) -> bool {
    index == 0
        || units[index - 1].1.chars().all(|c| !c.is_alphanumeric())
        || (units[index].1.chars().any(char::is_uppercase)
            && units[index - 1].1.chars().any(char::is_lowercase))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_and_grapheme_ranges_are_explicit() {
        for (query, value, tier) in [
            ("model", "/model", 0),
            ("mo", "/model", 1),
            ("cm", "/copy-markdown", 2),
            ("mdl", "/model", 3),
        ] {
            assert_eq!(matches(query, value).unwrap().0.0, tier);
        }
        assert!(matches("xyz", "/model").is_none());
        let value = "/中文👩‍💻e\u{301}";
        let (_, ranges) = matches("中👩‍💻e\u{301}", value).unwrap();
        let text = ranges.iter().map(|r| &value[r.clone()]).collect::<String>();
        assert_eq!(text, "中👩‍💻e\u{301}");
        assert!(matches("", value).unwrap().1.is_empty());
    }
}
