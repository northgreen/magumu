//! 独立坐标回归：字符串局部解码错误必须返回原文件位置。
use composition_config::ParsedDocument;
use proptest::prelude::*;

proptest! {
    #[test]
    fn invalid_escape_points_to_the_original_bad_character(
        content in any::<String>(), style in 0..3usize,
        bad in prop::sample::select(vec!['q', 'x', '!', 'G']),
    ) {
        let newline = ["\n", "\r\n", "\r"][style];
        let encoded = serde_json::to_string(&content).unwrap();
        let head = format!("/*中😀*/{newline}{{\"s\":{}",
            &encoded[..encoded.len() - 1]);
        let text = format!("{head}\\{bad}\"}}");
        let error = ParsedDocument::parse(&text).err().unwrap();
        prop_assert_eq!(error.pointer, "/s");
        prop_assert_eq!(error.position.offset, head.len() + 1);
        prop_assert_eq!(error.position.line, 2);
        let column = head.rsplit(['\r', '\n']).next().unwrap()
            .chars().count() + 2;
        prop_assert_eq!(error.position.column, column);
    }
}

#[test]
fn review_f3_keeps_the_bad_escape_coordinate() {
    let error = ParsedDocument::parse(r#"{"s":"\q"}"#).err().unwrap();
    assert_eq!(error.pointer, "/s");
    assert_eq!(error.position.offset, 7);
    assert_eq!(error.position.line, 1);
    assert_eq!(error.position.column, 8);
}
