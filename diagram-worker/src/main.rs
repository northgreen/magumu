//! 独立纯Rust Mermaid计算进程；不连接模型或网络
fn main() -> std::io::Result<()> {
    next_diagram_worker::worker_main()
}
