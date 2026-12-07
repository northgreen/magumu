//! 显式运行的模式隔离与大草稿移动基准；时间仅输出观测值。
use super::tests::{keys, ui};
use std::time::Instant;

#[test]
#[ignore = "显式运行Vim/普通模式按键基准"]
fn input_modes_latency() {
    let mut vim = ui(&"中e\u{301}👩‍💻 word\n".repeat(4000));
    let mut normal = ui("");
    normal.configure_keymap(Default::default()).unwrap();
    let mut vim_times = Vec::new();
    let mut plain_times = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        keys(&mut normal, &["a"]);
        plain_times.push(start.elapsed().as_micros());
        let start = Instant::now();
        keys(&mut vim, &["l", "h"]);
        vim_times.push(start.elapsed().as_micros());
    }
    vim_times.sort_unstable();
    plain_times.sort_unstable();
    println!(
        "VIM_LATENCY_US plain_p50={} plain_p95={} large_motion_pair_p50={} large_motion_pair_p95={}",
        plain_times[100], plain_times[190], vim_times[100], vim_times[190]
    );
    assert!(normal.vim_views.is_empty());
    assert!(vim.pane().editor.text.starts_with("中e\u{301}👩‍💻"));
}
