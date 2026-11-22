//! 独立纯Rust Mermaid计算进程；由TUI后端按需启动，不连接模型/网络
fn main() -> std::io::Result<()> {
    next_tui::diagram::worker_main()
}
