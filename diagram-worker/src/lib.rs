//! 不依赖agent/TUI的Mermaid协议、布局与进程限额
//! `component`仅为宿主开启稳定DTO描述，独立二进制无需组合内核
//!
//! worker_main 负责单次标准输入/输出协议，backend 负责有界布局；请求代次、
//! 进程启动、超时取消及 kill+wait 回收由宿主管理，不在布局函数中操作宿主进程
mod backend;
mod cells;
mod complexity;
mod data;
mod detour;
mod diagnostics;
mod flowchart;
mod flowchart_layout;
#[doc(hidden)]
pub mod platform;
pub use backend::{MAX_SOURCE, render_in_worker, validate, validate_grid};
pub use data::{Failure, Options, Reply, Request, Row};
use std::io::{Read, Write};

/// 布局实现及 Unicode 处理策略的缓存身份
pub const BACKEND: &str = "figurehead/ba20125c/cell-flowchart-v2/structure-v2";
/// 标准输入和输出的版本握手前缀；须逐字节匹配
pub const PROTOCOL: &str = "NEXT-DIAGRAM/1\n";

/// 只有独立worker调用，不能在多线程宿主内设置全局进程限额
///
/// 设置 OS 限额后读取一条有界 UTF-8 请求；握手、I/O、隔离失败返回 io 错误。
/// 布局失败输出 ERR 状态，成功输出 OK 与文本行；不读取第二条请求。
/// Windows 由父进程先绑定 Job 再写输入，读取后再次验证 Job 预算
pub fn worker_main() -> std::io::Result<()> {
    platform::limits()?;
    let mut source = String::new();
    std::io::stdin()
        .take(MAX_SOURCE as u64 + PROTOCOL.len() as u64 + 1)
        .read_to_string(&mut source)?;
    #[cfg(windows)]
    platform::verify_attachment()?;
    let source = source
        .strip_prefix(PROTOCOL)
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "图表worker协议版本不匹配")
        })?
        .to_owned();
    let request = Request {
        source,
        generation: 0,
        options: Options {
            max_columns: 512,
            max_rows: 512,
            max_cells: 65_536,
            timeout_ms: 1000,
            source_detail: false,
        },
    };
    write_reply(render_in_worker(&request), std::io::stdout().lock())
}

/// 子进程协议只输出状态和纯文本，宿主负责补回请求代次及语义组
fn write_reply(reply: Reply, mut stdout: impl Write) -> std::io::Result<()> {
    stdout.write_all(PROTOCOL.as_bytes())?;
    if let Some(failure) = reply.failure {
        return stdout.write_all(match failure {
            Failure::GridBudget => b"ERR grid\n",
            Failure::Timeout => b"ERR timeout\n",
            Failure::InvalidSource => b"ERR syntax\n",
            _ => b"ERR backend\n",
        });
    }
    stdout.write_all(b"OK\n")?;
    for row in reply.rows {
        writeln!(stdout, "{}", row.text)?;
    }
    Ok(())
}
