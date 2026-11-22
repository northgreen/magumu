//! 注入环境使跨平台路径测试不接触当前用户目录。
use super::{SourceError, SourceErrorKind, SourceResult};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
pub enum Platform {
    Unix,
    MacOs,
    Windows,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserDirectories {
    pub config: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
}
impl UserDirectories {
    pub fn discover() -> SourceResult<Self> {
        #[cfg(target_os = "windows")]
        return Self::resolve(Platform::Windows, |key| match key {
            "APPDATA" => windows::folder(false),
            "LOCALAPPDATA" => windows::folder(true),
            _ => None,
        });
        #[cfg(not(target_os = "windows"))]
        Self::resolve(
            if cfg!(target_os = "macos") {
                Platform::MacOs
            } else {
                Platform::Unix
            },
            |key| std::env::var_os(key),
        )
    }
    pub fn resolve(
        platform: Platform,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> SourceResult<Self> {
        let home = || absolute(&env, "HOME");
        let (config, state, cache) = match platform {
            Platform::Unix => (
                xdg(&env, "XDG_CONFIG_HOME", || Ok(home()?.join(".config")))?,
                xdg(&env, "XDG_STATE_HOME", || Ok(home()?.join(".local/state")))?,
                xdg(&env, "XDG_CACHE_HOME", || Ok(home()?.join(".cache")))?,
            ),
            Platform::MacOs => {
                let library = home()?.join("Library");
                let support = library.join("Application Support");
                return Ok(Self {
                    config: support.join("next-agents"),
                    state: support.join("next-agents/state"),
                    cache: library.join("Caches/next-agents"),
                });
            }
            Platform::Windows => {
                return Ok(Self {
                    config: absolute(&env, "APPDATA")?.join("next-agents"),
                    state: absolute(&env, "LOCALAPPDATA")?.join("next-agents/state"),
                    cache: absolute(&env, "LOCALAPPDATA")?.join("next-agents/cache"),
                });
            }
        };
        Ok(Self {
            config: config.join("next-agents"),
            state: state.join("next-agents"),
            cache: cache.join("next-agents"),
        })
    }
    pub fn create(&self) -> std::io::Result<()> {
        for path in [&self.config, &self.state, &self.cache] {
            super::files::create_private_directory(path)?;
        }
        Ok(())
    }
    pub fn create_state(&self) -> std::io::Result<()> {
        super::files::create_private_directory(&self.state)
    }
    /// 只探测历史路径；调用方展示提示，不移动、覆盖或删除任何会话。
    pub fn legacy_state(&self, previous: &Path) -> Option<PathBuf> {
        (previous != self.state && previous.is_dir()).then(|| previous.into())
    }
}
fn absolute(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> SourceResult<PathBuf> {
    let path = env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    path.ok_or_else(|| SourceError::new(SourceErrorKind::InvalidScope, Path::new(key)))
}
fn xdg(
    env: &impl Fn(&str) -> Option<OsString>,
    key: &str,
    fallback: impl FnOnce() -> SourceResult<PathBuf>,
) -> SourceResult<PathBuf> {
    match env(key).filter(|v| !v.is_empty()).map(PathBuf::from) {
        None => fallback(),
        Some(path) if path.is_absolute() => Ok(path),
        _ => Err(SourceError::new(
            SourceErrorKind::InvalidScope,
            Path::new(key),
        )),
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::{
        ffi::{OsString, c_void},
        os::windows::ffi::OsStringExt,
        ptr,
    };
    #[repr(C)]
    struct Guid {
        a: u32,
        b: u16,
        c: u16,
        d: [u8; 8],
    }
    const ROAMING: Guid = Guid {
        a: 0x3eb685db,
        b: 0x65f9,
        c: 0x4cf6,
        d: [0xa0, 0x3a, 0xe3, 0xef, 0x65, 0x72, 0x9f, 0x3d],
    };
    const LOCAL: Guid = Guid {
        a: 0xf1b32785,
        b: 0x6fba,
        c: 0x4fcf,
        d: [0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91],
    };
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            id: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(value: *mut c_void);
    }
    pub(super) fn folder(local: bool) -> Option<OsString> {
        let mut output = ptr::null_mut();
        // Known Folder API 为当前用户返回已重定向的目录；输出由 COM 分配器拥有。
        unsafe {
            let id = if local { &LOCAL } else { &ROAMING };
            if SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut output) < 0 {
                return None;
            }
            let mut len = 0;
            while *output.add(len) != 0 {
                len += 1;
            }
            let path = OsString::from_wide(std::slice::from_raw_parts(output, len));
            CoTaskMemFree(output.cast());
            Some(path)
        }
    }
}
