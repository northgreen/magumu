//! 外部编辑器边界：argv选择、私有临时文件和修订比较提交。
use magumu_session_api::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};
#[cfg(test)]
mod tests;

/// 受信外部编辑器；参数直接传给进程，正文路径作为最后一个参数。
#[derive(
    Clone, Debug, Default, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 显式argv优先于VISUAL、EDITOR和平台发现；空数组表示自动发现。
    #[schemars(schema_with = "argv_schema")]
    #[serde(deserialize_with = "parse_argv")]
    pub argv: Vec<String>,
}
fn argv_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array", "maxItems": 64,
        "items": {"type":"string", "maxLength":4096, "pattern":"^[^\\u0000]*$"},
        "prefixItems": [{"type":"string", "minLength":1, "maxLength":4096,
            "allOf":[{"pattern":"\\S"},{"pattern":"^[^\\u0000]*$"}]}]
    })
}
fn parse_argv<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<Vec<String>, D::Error> {
    let argv = Vec::<String>::deserialize(decoder)?;
    Settings { argv: argv.clone() }
        .validate()
        .map_err(serde::de::Error::custom)?;
    Ok(argv)
}
impl Settings {
    /// 验证拥有型argv；只执行程序及参数，不拼接shell命令。
    pub fn validate(&self) -> Result<()> {
        if self.argv.len() > 64
            || self.argv.iter().any(|a| a.contains('\0') || a.len() > 4096)
            || self.argv.first().is_some_and(|a| a.trim().is_empty())
        {
            return Err(Error::Configuration(
                "external_editor.argv 无效".into(),
            ));
        }
        Ok(())
    }
    pub(crate) fn command(&self) -> Result<Vec<String>> {
        self.validate()?;
        if !self.argv.is_empty() {
            return Ok(self.argv.clone());
        }
        for name in ["VISUAL", "EDITOR"] {
            let Some(value) = std::env::var_os(name) else {
                continue;
            };
            let value = value
                .into_string()
                .map_err(|_| Error::Configuration(format!("{name}: UTF-8")))?;
            if value.trim().is_empty() {
                continue;
            }
            let tokens = crate::command_syntax::tokenize(&value);
            if tokens
                .iter()
                .any(|t| t.quote != crate::command_syntax::Quote::None)
                || tokens.first().is_none_or(|t| t.value.is_empty())
            {
                return Err(Error::Configuration(format!(
                    "{name}: argv 引号未闭合或程序名为空"
                )));
            }
            return Ok(tokens.into_iter().map(|t| t.value).collect());
        }
        #[cfg(windows)]
        let names = ["notepad.exe"];
        #[cfg(not(windows))]
        let names = ["nvim", "vim", "vi", "nano"];
        let paths = std::env::var_os("PATH").unwrap_or_default();
        for name in names {
            for directory in std::env::split_paths(&paths) {
                let path = directory.join(name);
                if executable(&path) {
                    return Ok(vec![path.to_string_lossy().into_owned()]);
                }
            }
        }
        Err(Error::Configuration(
            "未发现外部编辑器；设置 external_editor.argv、VISUAL 或 EDITOR"
                .into(),
        ))
    }
}
fn executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "ui.external_editor.failure", version = 1)]
/// 外部编辑器的结构化失败；原始系统诊断不参与翻译。
pub enum Failure {
    /// 文件或进程I/O失败，保留原始诊断。
    Io(String),
    /// 子进程的非零退出码。
    Exit(i32),
    /// 子进程被信号中止。
    Cancelled,
    /// 编辑结果不是受检常规文件。
    InvalidFile,
    /// 编辑结果超过正文预算。
    TooLarge,
    /// 编辑结果不是UTF-8。
    InvalidUtf8,
    /// 终端恢复失败，保留原始诊断。
    Restore(String),
}
impl Failure {
    pub(crate) fn message_id(&self) -> &'static str {
        match self {
            Self::Cancelled => "editor-cancelled",
            Self::Exit(_) => "editor-exit",
            Self::InvalidUtf8 => "editor-invalid-utf8",
            Self::Restore(_) => "editor-restore",
            Self::Io(_) => "editor-io",
            Self::InvalidFile => "editor-invalid-file",
            Self::TooLarge => "editor-too-large",
        }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "external_editor::{self:?}")
    }
}
const LIMIT: u64 = 2 * 1024 * 1024;
pub(crate) struct Temporary {
    _directory: tempfile::TempDir,
    pub path: PathBuf,
}
impl Temporary {
    pub fn create(text: &str) -> std::result::Result<Self, Failure> {
        if text.len() as u64 > LIMIT {
            return Err(Failure::TooLarge);
        }
        let directory = tempfile::Builder::new()
            .prefix("magumu-editor-")
            .tempdir()
            .map_err(io_failure)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                directory.path(),
                std::fs::Permissions::from_mode(0o700),
            )
            .map_err(io_failure)?;
        }
        let path = directory.path().join("draft.md");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(io_failure)?;
        file.write_all(text.as_bytes()).map_err(io_failure)?;
        file.flush().map_err(io_failure)?;
        Ok(Self {
            _directory: directory,
            path,
        })
    }
    pub fn read(&self) -> std::result::Result<String, Failure> {
        let metadata =
            std::fs::symlink_metadata(&self.path).map_err(io_failure)?;
        if !metadata.is_file() {
            return Err(Failure::InvalidFile);
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(&self.path).map_err(io_failure)?;
        let metadata = file.metadata().map_err(io_failure)?;
        if !metadata.is_file() {
            return Err(Failure::InvalidFile);
        }
        if metadata.len() > LIMIT {
            return Err(Failure::TooLarge);
        }
        let mut bytes = vec![];
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(io_failure)?;
        if bytes.len() as u64 > LIMIT {
            return Err(Failure::TooLarge);
        }
        String::from_utf8(bytes).map_err(|_| Failure::InvalidUtf8)
    }
}
fn io_failure(error: std::io::Error) -> Failure {
    Failure::Io(error.to_string())
}

pub(crate) struct Request {
    pub argv: Vec<String>,
    pub text: String,
    pub target: Target,
}
pub(crate) enum Target {
    Draft {
        window: crate::framework::WindowId,
        buffer: crate::framework::BufferId,
        revision: u64,
        original: String,
    },
    Role {
        window: crate::framework::WindowId,
        buffer: crate::framework::BufferId,
        revision: u64,
        original: magumu_session_api::Role,
    },
}
impl crate::Ui {
    pub(crate) fn report_editor_failure(&mut self, failure: Failure) {
        self.notify(
            crate::notifications::Level::Error,
            self.translation.fields(
                failure.message_id(),
                [("diagnostic", failure.to_string())],
            ),
        );
        self.editor_failure = Some(failure);
    }
    pub(crate) fn request_external_editor(
        &mut self,
        role: Option<&str>,
    ) -> Result<()> {
        if self.editor_request.is_some() {
            return Err(Error::InvalidTransition("外部编辑器已在等待".into()));
        }
        let window = self
            .desktop
            .focused()
            .ok_or_else(|| Error::Unknown("Window".into()))?;
        let buffer = self.desktop.window(window).unwrap().buffer;
        let revision = self.desktop.buffer(buffer).unwrap().revision;
        let (text, target) =
            if let Some(name) = role {
                let original =
                    self.snapshot.roles.get(name).cloned().ok_or_else(
                        || Error::Unknown(format!("role:{name}")),
                    )?;
                (
                    original.system_prompt.clone(),
                    Target::Role {
                        window,
                        buffer,
                        revision,
                        original,
                    },
                )
            } else {
                if !self.focused_editable() {
                    return Err(Error::InvalidTransition(
                        "当前窗口没有可编辑草稿".into(),
                    ));
                }
                let original = self.pane().editor.text.clone();
                (
                    original.clone(),
                    Target::Draft {
                        window,
                        buffer,
                        revision,
                        original,
                    },
                )
            };
        self.editor_request = Some(Request {
            argv: self.editor_settings.command()?,
            text,
            target,
        });
        self.editor_failure = None;
        self.input_state.cancel();
        self.close_which_key();
        Ok(())
    }
    pub(crate) fn apply_external_draft(
        &mut self,
        target: Target,
        text: String,
    ) -> Result<Option<magumu_session_api::Command>> {
        let (window, buffer, revision) = match &target {
            Target::Draft {
                window,
                buffer,
                revision,
                ..
            }
            | Target::Role {
                window,
                buffer,
                revision,
                ..
            } => (*window, *buffer, *revision),
        };
        if self
            .desktop
            .window(window)
            .is_none_or(|w| w.buffer != buffer)
            || self
                .desktop
                .buffer(buffer)
                .is_none_or(|b| b.revision != revision)
        {
            return Err(Error::InvalidTransition(
                "外部编辑器修订冲突，原值保留".into(),
            ));
        }
        match target {
            Target::Draft { original, .. } => {
                if self
                    .desktop
                    .buffer(buffer)
                    .and_then(|b| b.content.pane.as_ref())
                    .is_none_or(|p| p.editor.text != original)
                {
                    return Err(Error::InvalidTransition(
                        "外部编辑器草稿冲突，原值保留".into(),
                    ));
                }
                let previous = self.desktop.focused();
                self.focus_window(window)?;
                let before = self.edit_before();
                self.pane().editor.text = text;
                self.pane().editor.cursor = self.pane().editor.text.len();
                self.edit_after(before);
                if let Some(previous) = previous.filter(|p| *p != window) {
                    self.focus_window(previous)?;
                }
                self.notify(
                    crate::notifications::Level::Info,
                    self.translation.label("editor-applied"),
                );
                Ok(None)
            }
            Target::Role { original, .. } => {
                Ok(Some(magumu_session_api::Command::UpdateRolePrompt {
                    role: original.name.clone(),
                    expected: original,
                    prompt: text,
                }))
            }
        }
    }
}
