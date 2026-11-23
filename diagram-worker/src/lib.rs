//! 不依赖agent/TUI的Mermaid协议、布局与进程限额
//! `component`仅为宿主开启稳定DTO描述，独立二进制无需组合内核
mod backend;
mod data;
mod diagnostics;
#[doc(hidden)]
pub mod platform;
pub use backend::{MAX_SOURCE, render_in_worker, validate, validate_grid};
pub use data::{Failure, Options, Reply, Request, Row};
use std::io::{Read, Write};

pub const BACKEND: &str = "figurehead/ba20125c/unicode-grapheme-v1";
pub const PROTOCOL: &str = "NEXT-DIAGRAM/1\n";

/// 只有独立worker调用，不能在多线程宿主内设置全局进程限额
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
