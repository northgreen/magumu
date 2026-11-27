//! 独立纯 Rust Mermaid 计算入口；不连接模型或网络，不链接 agent/TUI
//! 进程限额只在此 worker 应用，不能把入口移入多线程宿主执行
fn main() -> std::io::Result<()> {
    magumu_diagram_worker::worker_main()
}
