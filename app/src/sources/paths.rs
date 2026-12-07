//! 平台标准目录解析；环境由调用者注入以隔离路径测试
//!
//! 只返回配置/状态/缓存位置，创建由显式方法完成，旧目录只探测不迁移
use super::{SourceError, SourceErrorKind, SourceResult};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
/// 目录解析规则；与测试宿主当前平台解耦
pub enum Platform {
    /// XDG 目录或 HOME 回退目录
    Unix,
    /// HOME/Library 下的 Application Support 与 Caches
    MacOs,
    /// Roaming/Local AppData
    Windows,
}
#[derive(Clone, Debug, PartialEq, Eq)]
/// magumu 私有应用目录，路径解析不访问用户配置正文
pub struct UserDirectories {
    /// 配置与全局指令目录
    pub config: PathBuf,
    /// Journal、知识库、信任库与诊断目录的父目录
    pub state: PathBuf,
    /// 可重建缓存目录
    pub cache: PathBuf,
}
impl UserDirectories {
    /// 使用当前平台环境或 Windows Known Folder API 解析目录
    /// 必需位置缺失或非绝对路径返回 InvalidScope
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
    /// 使用给定平台与环境查询器解析，不创建目录
    /// 非空相对 XDG 路径及缺失的必需 HOME/AppData 返回 InvalidScope
    pub fn resolve(
        platform: Platform,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> SourceResult<Self> {
        let home = || absolute(&env, "HOME");
        let (config, state, cache) = match platform {
            Platform::Unix => (
                xdg(&env, "XDG_CONFIG_HOME", || Ok(home()?.join(".config")))?,
                xdg(&env, "XDG_STATE_HOME", || {
                    Ok(home()?.join(".local/state"))
                })?,
                xdg(&env, "XDG_CACHE_HOME", || Ok(home()?.join(".cache")))?,
            ),
            Platform::MacOs => {
                let library = home()?.join("Library");
                let support = library.join("Application Support");
                return Ok(Self {
                    config: support.join("magumu"),
                    state: support.join("magumu/state"),
                    cache: library.join("Caches/magumu"),
                });
            }
            Platform::Windows => {
                return Ok(Self {
                    config: absolute(&env, "APPDATA")?.join("magumu"),
                    state: absolute(&env, "LOCALAPPDATA")?.join("magumu/state"),
                    cache: absolute(&env, "LOCALAPPDATA")?.join("magumu/cache"),
                });
            }
        };
        Ok(Self {
            config: config.join("magumu"),
            state: state.join("magumu"),
            cache: cache.join("magumu"),
        })
    }
    /// 依次创建三类目录；I/O 失败立即返回，已创建目录不回滚
    pub fn create(&self) -> std::io::Result<()> {
        for path in [&self.config, &self.state, &self.cache] {
            super::files::create_private_directory(path)?;
        }
        Ok(())
    }
    /// 仅创建状态目录；Unix 新目录为 0700，已有目录权限不变
    pub fn create_state(&self) -> std::io::Result<()> {
        super::files::create_private_directory(&self.state)
    }
    /// 只探测历史路径；调用方展示提示，不移动、覆盖或删除任何会话。
    pub fn legacy_state(&self, previous: &Path) -> Option<PathBuf> {
        (previous != self.state && previous.is_dir()).then(|| previous.into())
    }
}
fn absolute(
    env: &impl Fn(&str) -> Option<OsString>,
    key: &str,
) -> SourceResult<PathBuf> {
    let path = env(key).map(PathBuf::from).filter(|p| p.is_absolute());
    path.ok_or_else(|| {
        SourceError::new(SourceErrorKind::InvalidScope, Path::new(key))
    })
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
    // SAFETY: 以下函数只接受调用方提供的有效 GUID、token 与输出指针；folder() 在调用前核对参数。
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            id: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32;
    }
    // SAFETY: CoTaskMemFree 只接受 SHGetKnownFolderPath 返回的 COM 分配指针；folder() 在复制后调用一次。
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(value: *mut c_void);
    }
    pub(super) fn folder(local: bool) -> Option<OsString> {
        let mut output = ptr::null_mut();
        // SAFETY: GUID 与输出指针在调用期间有效，空 token 查询当前用户
        // 成功后 API 保证 output 是以 NUL 结尾的 UTF-16 COM 分配内存
        // 扫描不越过终止符，复制为 OsString 后只用 CoTaskMemFree 释放一次
        unsafe {
            let id = if local { &LOCAL } else { &ROAMING };
            if SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut output) < 0 {
                return None;
            }
            let mut len = 0;
            while *output.add(len) != 0 {
                len += 1;
            }
            let path =
                OsString::from_wide(std::slice::from_raw_parts(output, len));
            CoTaskMemFree(output.cast());
            Some(path)
        }
    }
}
