//! 来源映射的线性参考模型，与生产二分查找及单调游标分别对照。
use magumu_tui::scene::text::SourceMap;
use proptest::prelude::*;
use std::ops::Range;

fn map(parts: &[(usize, usize, usize)], line: usize) -> SourceMap {
    let mut display = 0;
    let mut source = 0;
    let mut ranges = Vec::new();
    for &(padding, display_len, source_len) in parts {
        display += padding;
        ranges.push((
            display..display + display_len,
            source..source + source_len,
        ));
        display += display_len;
        source += source_len;
    }
    SourceMap { line, ranges }
}

fn point_reference(map: &SourceMap, byte: usize) -> Option<(usize, usize)> {
    for (display, source) in &map.ranges {
        if display.contains(&byte) {
            let offset = if display.len() == source.len() {
                byte - display.start
            } else {
                0
            };
            return Some((map.line, source.start + offset));
        }
    }
    None
}

fn range_reference(
    map: &SourceMap,
    bytes: Range<usize>,
) -> Option<Range<usize>> {
    for (display, source) in &map.ranges {
        if display.contains(&bytes.start) {
            if display.len() != source.len() {
                return Some(source.clone());
            }
            return Some(
                source.start + bytes.start - display.start
                    ..source.start + bytes.end.min(display.end) - display.start,
            );
        }
    }
    None
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn point_lookup_and_cursor_match_linear_reference(
        parts in proptest::collection::vec((0usize..6, 1usize..9, 1usize..9), 0..24),
        line in any::<usize>(),
        query_width in 1usize..12,
    ) {
        let map = map(&parts, line);
        let end = map.ranges.last().map_or(0, |(display, _)| display.end) + 3;
        let mut cursor = map.cursor();
        for byte in 0..end {
            prop_assert_eq!(map.point(byte), point_reference(&map, byte));
            let query = byte..byte + query_width;
            prop_assert_eq!(cursor.map_range(&query), range_reference(&map, query));
        }
    }

    #[test]
    fn decoration_has_no_source_and_expansion_keeps_one_original_range(
        padding in 1usize..20,
        expanded in 2usize..40,
        line in any::<usize>(),
    ) {
        let map = map(&[(padding, expanded, 1)], line);
        for byte in 0..padding {
            prop_assert_eq!(map.point(byte), None);
        }
        let mut cursor = map.cursor();
        for byte in padding..padding + expanded {
            prop_assert_eq!(map.point(byte), Some((line, 0)));
            prop_assert_eq!(cursor.map_range(&(byte..byte + 1)), Some(0..1));
        }
        prop_assert_eq!(map.point(padding + expanded), None);
    }
}
