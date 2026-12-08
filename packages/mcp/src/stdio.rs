//! stdio 严格帧边缘；协议消息与取消仍交官方 SDK，坏帧立即关闭连接，等待有明确上限。
use rmcp::{
    RoleClient,
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    sync::Mutex,
};

/// 与官方SDK默认stdio限额一致；一条错误帧立即使连接失效。
const MAX_FRAME: usize = 16 * 1024 * 1024;
pub(crate) struct Stdio {
    child: Child,
    input: Arc<Mutex<Option<ChildStdin>>>,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    failed: bool,
}
impl Stdio {
    pub(crate) fn spawn(
        mut command: tokio::process::Command,
    ) -> io::Result<Self> {
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut child = command.spawn()?;
        let input = child.stdin.take().ok_or_else(missing)?;
        let output = child.stdout.take().ok_or_else(missing)?;
        Ok(Self {
            child,
            input: Arc::new(Mutex::new(Some(input))),
            output: BufReader::new(output),
            partial: Vec::new(),
            failed: false,
        })
    }
    async fn frame(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            let bytes = self.output.fill_buf().await.ok()?;
            if bytes.is_empty() {
                return None;
            }
            let end = bytes.iter().position(|byte| *byte == b'\n');
            let length = end.map_or(bytes.len(), |end| end + 1);
            if self.partial.len().saturating_add(length) > MAX_FRAME {
                return None;
            }
            self.partial.extend_from_slice(&bytes[..length]);
            self.output.consume(length);
            if end.is_some() {
                // 不记录坏帧内容，未知语法或消息Shape直接关闭传输。
                let result = serde_json::from_slice(&self.partial).ok();
                self.partial.clear();
                return result;
            }
        }
    }
}
fn missing() -> io::Error {
    io::Error::other("MCP stdio句柄缺失")
}
impl Transport<RoleClient> for Stdio {
    type Error = io::Error;
    fn send(
        &mut self,
        message: TxJsonRpcMessage<RoleClient>,
    ) -> impl std::future::Future<Output = io::Result<()>> + Send + 'static
    {
        let input = self.input.clone();
        async move {
            let mut bytes =
                serde_json::to_vec(&message).map_err(|_| missing())?;
            bytes.push(b'\n');
            let mut lock = input.lock().await;
            let input = lock.as_mut().ok_or_else(missing)?;
            input.write_all(&bytes).await?;
            input.flush().await
        }
    }
    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        if self.failed {
            return None;
        }
        let frame = self.frame().await;
        if frame.is_none() {
            self.failed = true;
        }
        frame
    }
    async fn close(&mut self) -> io::Result<()> {
        self.input.lock().await.take();
        match tokio::time::timeout(Duration::from_secs(1), self.child.wait())
            .await
        {
            Ok(result) => {
                result?;
            }
            Err(_) => self.child.kill().await?,
        }
        Ok(())
    }
}
