//! 独立诊断日志：后台有界队列、JSONL 轮转、跨进程串行写入
//!
//! Logging 持有 subscriber 刷盘守卫和脱敏表，RollingWriter 统一执行最终脱敏
//! 诊断允许丢弃且不承诺掉电持久化；业务恢复只由独立 Journal 负责
#[cfg(test)]
use composition_compat::ExportObject;
use composition_compat::component_interface;
use magumu_agent::{Error, Result};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    str::FromStr,
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tracing_subscriber::{
    filter::{LevelFilter, Targets},
    prelude::*,
};

/// 应用全生命周期的诊断资源；Drop 刷完队列后报告丢弃/写入失败计数
pub struct Logging {
    /// 启用时的日志目录；None 表示未安装文件 subscriber
    pub directory: Option<PathBuf>,
    guard: Option<tracing_appender::non_blocking::WorkerGuard>,
    dropped: Option<tracing_appender::non_blocking::ErrorCounter>,
    write_errors: Arc<AtomicUsize>,
    secrets: Arc<RwLock<Vec<String>>>,
}
#[derive(composition_host::Component)]
struct Diagnostics {
    #[input]
    logging: std::rc::Rc<Logging>,
}
#[derive(Debug, PartialEq, composition_compat::ComponentValue)]
#[component_value(name = "app.diagnostics_status", version = 1)]
struct DiagnosticsStatus {
    enabled: bool,
    dropped: usize,
    write_errors: usize,
}
#[component_interface(namespace = "app", name = "diagnostics", version = 2)]
impl Diagnostics {
    /// 只读取计数，不获得业务历史、密钥表或日志正文
    pub fn status(&self) -> composition_compat::Result<DiagnosticsStatus> {
        Ok(self.logging.status())
    }
}
impl Logging {
    /// 原生subscriber由应用持有，组件目录提供同一日志资源的诊断门面
    /// 装配失败返回 Protocol；守卫继续由调用方持有直到运行时关闭
    pub async fn install(
        self: &std::rc::Rc<Self>,
        application: &magumu_agent::Application,
    ) -> magumu_agent::Result<()> {
        application
            .install::<Diagnostics>(DiagnosticsInputs {
                logging: self.clone(),
            })
            .await
            .map_err(|error| magumu_agent::Error::Protocol(error.to_string()))?;
        Ok(())
    }
    /// 只读取诊断计数，不访问业务历史、密钥表或日志正文
    fn status(&self) -> DiagnosticsStatus {
        DiagnosticsStatus {
            enabled: self.directory.is_some(),
            dropped: self.dropped_lines(),
            write_errors: self.write_errors.load(Ordering::Relaxed),
        }
    }
    /// 创建有界后台文件日志并安装进程全局 subscriber
    ///
    /// None 禁用文件日志但仍校验 level；无效级别或重复 subscriber 返回
    /// Configuration，文件初始化错误直接返回；队列饱和只累计丢弃数
    pub fn init(directory: Option<PathBuf>, level: &str) -> Result<Self> {
        let level = LevelFilter::from_str(level).map_err(|_| {
            Error::Configuration("--log-level 必须为 off/error/warn/info/debug/trace".into())
        })?;
        let Some(directory) = directory else {
            return Ok(Self {
                directory: None,
                guard: None,
                dropped: None,
                write_errors: Arc::new(AtomicUsize::new(0)),
                secrets: Arc::new(RwLock::new(vec![])),
            });
        };
        let writer = RollingWriter::new(&directory, 5 * 1024 * 1024, 3)?;
        let write_errors = writer.write_errors.clone();
        let secrets = writer.secrets.clone();
        let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
            .buffered_lines_limit(1024)
            .lossy(true)
            .finish(writer);
        let dropped = writer.error_counter();
        // 仅启用本项目目标，debug/trace 也不打开 HTTP 依赖的请求正文日志
        let targets = Targets::new()
            .with_default(LevelFilter::OFF)
            .with_target("magumu_agent", level)
            .with_target("magumu", level)
            .with_target("magumu_tui", level)
            .with_target("magumu_perf", level);
        tracing_subscriber::registry()
            .with(targets)
            .with(
                tracing_subscriber::fmt::layer()
                    .json()
                    .with_ansi(false)
                    .with_writer(writer),
            )
            .try_init()
            .map_err(|e| Error::Configuration(format!("无法初始化诊断日志：{e}")))?;
        Ok(Self {
            directory: Some(directory),
            guard: Some(guard),
            dropped: Some(dropped),
            write_errors,
            secrets,
        })
    }
    /// 返回后台队列累计丢弃数；禁用日志时为零，不含文件写入错误
    pub fn dropped_lines(&self) -> usize {
        self.dropped
            .as_ref()
            .map(|c| c.dropped_lines())
            .unwrap_or(0)
    }
    /// 将配置引用的已存在非空环境密钥登记到最终写入器脱敏表
    pub fn secret_registry(&self) -> magumu_agent::network_audit::SecretRegistry {
        self.secrets.clone()
    }
    /// 将配置引用的已存在非空环境密钥登记到最终写入器脱敏表
    /// 不记录环境变量值；写锁中毒返回 Configuration，缺失变量留给 Provider 校验
    pub fn protect_model_credentials(&self, config: &magumu_agent::Config) -> Result<()> {
        let mut secrets = self
            .secrets
            .write()
            .map_err(|_| Error::Configuration("日志脱敏状态不可用".into()))?;
        for model in &config.providers {
            if let Some(key) = model
                .api_key_env
                .as_ref()
                .and_then(|name| std::env::var(name).ok())
                .filter(|key| !key.is_empty())
                && !secrets.contains(&key)
            {
                secrets.push(key);
            }
        }
        Ok(())
    }
    /// 返回动态 provider-load 使用的登记回调，必须在装配 Provider 前调用
    /// 缺失凭据交由 Provider 停用判定；脱敏写锁失败仍阻止传输创建。
    pub fn credential_protector(&self) -> crate::components::CredentialProtector {
        let secrets = self.secrets.clone();
        std::rc::Rc::new(move |provider| {
            if let Some(name) = &provider.api_key_env
                && let Ok(key) = std::env::var(name)
                && !key.trim().is_empty()
            {
                let mut secrets = secrets
                    .write()
                    .map_err(|_| Error::Configuration("日志脱敏状态不可用".into()))?;
                if !secrets.contains(&key) {
                    secrets.push(key);
                }
            }
            Ok(())
        })
    }
}
impl Drop for Logging {
    fn drop(&mut self) {
        let dropped = self.dropped_lines();
        if dropped > 0 {
            tracing::warn!(
                event = "diagnostic_queue_overflow",
                dropped_lines = dropped,
                "诊断队列饱和，部分诊断日志已丢弃；业务 Journal 不受影响"
            );
        }
        // 先刷完后台队列；正常退出及 unwind 均保留最后的诊断事件
        self.guard.take();
        let errors = self.write_errors.load(Ordering::Relaxed);
        if errors > 0 || dropped > 0 {
            eprintln!(
                "诊断日志未完整保存：写入失败 {errors} 次，队列丢弃 {dropped} 条；业务 Journal 独立保存"
            );
        }
    }
}

struct RollingWriter {
    directory: PathBuf,
    lock: File,
    pending: Vec<u8>,
    max_bytes: u64,
    backups: usize,
    write_errors: Arc<AtomicUsize>,
    secrets: Arc<RwLock<Vec<String>>>,
}
impl RollingWriter {
    fn new(directory: &Path, max_bytes: u64, backups: usize) -> io::Result<Self> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        let lock = open_private(&directory.join("diagnostic.lock"), false)?;
        drop(open_private(&directory.join("diagnostic.jsonl"), false)?);
        Ok(Self {
            directory: directory.into(),
            lock,
            pending: vec![],
            max_bytes,
            backups,
            write_errors: Arc::new(AtomicUsize::new(0)),
            secrets: Arc::new(RwLock::new(vec![])),
        })
    }
    fn path(&self, index: usize) -> PathBuf {
        self.directory.join(if index == 0 {
            "diagnostic.jsonl".into()
        } else {
            format!("diagnostic.jsonl.{index}")
        })
    }
    fn append_line(&self, line: &[u8]) -> io::Result<()> {
        let secrets = self
            .secrets
            .read()
            .map_err(|_| io::Error::other("日志脱敏状态不可用"))?;
        let mut value: serde_json::Value =
            serde_json::from_slice(line).map_err(io::Error::other)?;
        value["pid"] = serde_json::json!(std::process::id());
        redact(&mut value, &secrets);
        let mut protected = serde_json::to_vec(&value).map_err(io::Error::other)?;
        protected.push(b'\n');
        if protected.len() > 65536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "redacted diagnostic event exceeds 64KiB",
            ));
        }
        let line = &protected;
        // 脱敏完成后再持跨进程文件锁；修复尾行、轮转与整行写入不可交错
        self.lock.lock()?;
        let result = (|| {
            let current = self.path(0);
            let mut file = open_private(&current, false)?;
            let size = repair_tail(&mut file)?;
            drop(file);
            if size > 0 && size + line.len() as u64 > self.max_bytes {
                for index in (1..=self.backups).rev() {
                    let destination = self.path(index);
                    let source = self.path(index - 1);
                    if destination.exists() {
                        std::fs::remove_file(&destination)?;
                    }
                    if source.exists() {
                        std::fs::rename(source, destination)?;
                    }
                }
            }
            let mut file = open_private(&current, false)?;
            file.write_all(line)?;
            file.flush()
        })();
        let unlocked = self.lock.unlock();
        result.and(unlocked)
    }
}
fn repair_tail(file: &mut File) -> io::Result<u64> {
    let size = file.metadata()?.len();
    if size == 0 {
        return Ok(0);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(size);
    }
    // 单条事件有64KiB上限，只需检查最后一个事件范围
    let start = size.saturating_sub(65536);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let complete = tail
        .iter()
        .rposition(|b| *b == b'\n')
        .map(|i| start + i as u64 + 1)
        .unwrap_or(0);
    file.set_len(complete)?;
    Ok(complete)
}
fn redact(value: &mut serde_json::Value, secrets: &[String]) {
    match value {
        serde_json::Value::String(text) => {
            for secret in secrets {
                *text = text.replace(secret, "[REDACTED]");
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                redact(value, secrets);
            }
        }
        serde_json::Value::Object(values) => {
            for value in values.values_mut() {
                redact(value, secrets);
            }
        }
        _ => {}
    }
}
fn open_private(path: &Path, truncate: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).read(true);
    if truncate {
        options.truncate(true);
    } else {
        options.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
impl Write for RollingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let result = (|| {
            self.pending.extend_from_slice(bytes);
            while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let line = self.pending.drain(..=end).collect::<Vec<_>>();
                if line.len() > 65536 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "diagnostic event exceeds 64KiB",
                    ));
                }
                self.append_line(&line)?;
            }
            if self.pending.len() > 65536 {
                self.pending.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "diagnostic event exceeds 64KiB",
                ));
            }
            Ok(bytes.len())
        })();
        if result.is_err() {
            self.write_errors.fetch_add(1, Ordering::Relaxed);
        }
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn generated_diagnostics_preserves_manual_contract_and_status_payload() {
        use composition_compat::ComponentValue;
        use std::rc::Rc;
        assert_eq!(Diagnostics::contract().interface.major, 2);
        assert_eq!(
            Diagnostics::contract().methods["status"].output,
            DiagnosticsStatus::shape(&mut Default::default())
        );
        tokio::task::LocalSet::new()
            .run_until(async {
                let application = magumu_agent::Application::new();
                application.start().await.unwrap();
                let logging = Rc::new(Logging::init(None, "off").unwrap());
                logging.install(&application).await.unwrap();
                let scope = application
                    .scope("diagnostics.test", vec!["app.diagnostics/v2".into()])
                    .await
                    .unwrap();
                let object = scope.require("app.diagnostics/v2").await.unwrap();
                let client = DiagnosticsClient::new(object, scope.context()).unwrap();
                let payload = client.status().await.unwrap();
                assert_eq!(
                    payload,
                    DiagnosticsStatus {
                        enabled: false,
                        dropped: 0,
                        write_errors: 0
                    }
                );
                scope.close().await.unwrap();
                assert!(client.status().await.is_err());
                drop(client);
                application.shutdown().await.unwrap();
            })
            .await;
    }
    #[test]
    fn rotation_keeps_complete_json_lines_and_bounded_archives() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = RollingWriter::new(dir.path(), 80, 2).unwrap();
        for id in 0..40 {
            let line = format!("{{\"event\":\"test\",\"id\":{id}}}\n");
            let cut = line.len() / 2;
            writer.write_all(&line.as_bytes()[..cut]).unwrap();
            writer.write_all(&line.as_bytes()[cut..]).unwrap();
        }
        for index in 0..3 {
            let path = writer.path(index);
            let data = std::fs::read_to_string(path).unwrap();
            assert!(data.len() <= 80);
            for line in data.lines() {
                serde_json::from_str::<serde_json::Value>(line).unwrap();
            }
        }
        assert!(!writer.path(3).exists());
        assert!(
            std::fs::read_to_string(writer.path(0))
                .unwrap()
                .contains("39")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(writer.path(0))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[test]
    fn independent_writers_coordinate_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = RollingWriter::new(dir.path(), 80, 2).unwrap();
        let mut second = RollingWriter::new(dir.path(), 80, 2).unwrap();
        for _ in 0..10 {
            first.write_all(b"{\"writer\":1}\n").unwrap();
            second.write_all(b"{\"writer\":2}\n").unwrap();
        }
        for index in 0..3 {
            for line in std::fs::read_to_string(first.path(index)).unwrap().lines() {
                serde_json::from_str::<serde_json::Value>(line).unwrap();
            }
        }
    }
    #[test]
    fn failed_writes_are_counted_and_invalid_active_file_fails_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = RollingWriter::new(dir.path(), 1024, 2).unwrap();
        assert!(writer.write_all(&vec![b'x'; 65537]).is_err());
        assert_eq!(writer.write_errors.load(Ordering::Relaxed), 1);
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(other.path().join("diagnostic.jsonl")).unwrap();
        assert!(RollingWriter::new(other.path(), 1024, 2).is_err());
    }
    #[test]
    fn redaction_handles_escaped_nested_fields_before_disk_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = RollingWriter::new(dir.path(), 1024, 2).unwrap();
        let secret = "test-only-\"credential\\值";
        writer.secrets.write().unwrap().push(secret.into());
        let line = serde_json::json!({
            "fields": {
                "model": format!("prefix {secret}")
            },
            "spans": [
                {"value": secret}
            ]
        })
        .to_string()
            + "\n";
        writer.write_all(line.as_bytes()).unwrap();
        let stored = std::fs::read_to_string(writer.path(0)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(value["fields"]["model"], "prefix [REDACTED]");
        assert_eq!(value["spans"][0]["value"], "[REDACTED]");
    }
    #[test]
    fn append_repairs_only_an_incomplete_final_event() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("diagnostic.jsonl"),
            b"{\"valid\":1}\n{\"torn\":",
        )
        .unwrap();
        let mut writer = RollingWriter::new(dir.path(), 1024, 2).unwrap();
        writer.write_all(b"{\"valid\":2}\n").unwrap();
        let stored = std::fs::read_to_string(writer.path(0)).unwrap();
        let values = stored
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["valid"], 1);
        assert_eq!(values[1]["valid"], 2);
        assert_eq!(values[1]["pid"], std::process::id());
    }
}
