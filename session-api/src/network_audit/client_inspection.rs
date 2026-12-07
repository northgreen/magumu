//! 可信检视和显式导出；只读取审计组件，不触发任何业务HTTP。
use super::*;
use std::path::Path;
use tokio::io::AsyncWriteExt;
impl Client {
    /// OAuth/SDK可在收到凭据后登记，后续正文立即使用同一内存表脱敏。
    pub async fn register_secret(&self, secret: String) -> Result<()> {
        self.inspect(move |client| async move {
            client.register_secret(secret).await
        })
        .await
    }
    /// 读取指定元数据记录，过期记录显式失败。
    pub async fn record(&self, id: u64) -> Result<Record> {
        self.inspect(move |client| async move { client.record(id).await })
            .await
    }
    /// 读取一个16KiB以内的安全投影块，不聚合完整响应。
    pub async fn body(&self, id: u64, index: u32) -> Result<BodyPage> {
        self.inspect(move |client| async move { client.body(id, index).await })
            .await
    }
    pub(super) async fn inspect<T, F>(
        &self,
        operation: impl FnOnce(NetworkAuditClient) -> F,
    ) -> Result<T>
    where
        F: Future<
            Output = composition_compat::Result<
                std::result::Result<T, Failure>,
            >,
        >,
    {
        let scope = self
            .application
            .scope("network.inspect", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let result = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let client = NetworkAuditClient::new(object, scope.context())
                .map_err(bridge)?;
            operation(client)
                .await
                .map_err(bridge)?
                .map_err(|_| Error::Io("audit source unavailable".into()))
        }
        .await;
        let cleanup = scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
    /// 用户显式选择路径的脱敏JSONL导出；create_new禁止覆盖和符号链接目标。
    /// 逐块写入，失败删除本次创建的残片，目录由调用方选择。
    pub async fn export(&self, id: u64, destination: &Path) -> Result<()> {
        let record = self.record(id).await?;
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(destination).await.map_err(|_| {
            Error::Io("audit export destination unavailable".into())
        })?;
        let result = async {
            write_line(&mut file, &record).await?;
            for index in 0..record.body_parts {
                let page = self.body(id, index).await?;
                let part = page.part.ok_or_else(|| {
                    Error::Io("audit export source changed".into())
                })?;
                write_line(&mut file, &part).await?;
            }
            file.sync_all().await.map_err(|_| export_error())
        }
        .await;
        drop(file);
        if result.is_err() {
            let _ = tokio::fs::remove_file(destination).await;
        }
        result
    }
}
fn export_error() -> Error {
    Error::Io("audit export write failed".into())
}
async fn write_line(
    file: &mut tokio::fs::File,
    value: &impl serde::Serialize,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| export_error())?;
    bytes.push(b'\n');
    file.write_all(&bytes).await.map_err(|_| export_error())
}
