//! 真实解析线程以独立身份收集警告，消费与清空保持线程局部。

use figurehead::{
    core::Parser,
    plugins::flowchart::{
        FlowchartDatabase, FlowchartParser, clear_warnings, take_warnings,
    },
};
use proptest::prelude::*;
use std::sync::Barrier;

/// 所有线程都完成解析后再消费，进程级警告容器会产生串入或丢失。
fn collect(marker: &str, barrier: &Barrier) -> Vec<String> {
    clear_warnings();
    let source =
        format!("flowchart TD\nnode_{marker} --> sink_{marker}\n{marker} @@@@");
    // 捕获意外panic仍抵达屏障，让另一个解析线程始终可以收尾。
    let parsed = std::panic::catch_unwind(|| {
        let mut database = FlowchartDatabase::default();
        let _ = FlowchartParser::new().parse(&source, &mut database);
    });
    barrier.wait();
    let warnings = take_warnings();
    assert!(take_warnings().is_empty());
    parsed.expect("解析器应通过Result返回无效语句");
    warnings
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn warnings_are_isolated_between_concurrent_parsers(seed in any::<u64>()) {
        let left = format!("left_{seed:016x}");
        let right = format!("right_{seed:016x}");
        clear_warnings();
        let barrier = Barrier::new(2);
        let (left_warnings, right_warnings) = std::thread::scope(|scope| {
            let left_task = scope.spawn(|| collect(&left, &barrier));
            let right_task = scope.spawn(|| collect(&right, &barrier));
            (left_task.join().unwrap(), right_task.join().unwrap())
        });
        prop_assert!(left_warnings.iter().any(|text| text.contains(&left)));
        prop_assert!(right_warnings.iter().any(|text| text.contains(&right)));
        prop_assert!(left_warnings.iter().all(|text| !text.contains(&right)));
        prop_assert!(right_warnings.iter().all(|text| !text.contains(&left)));
        prop_assert!(take_warnings().is_empty());
    }
}
