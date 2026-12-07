//! 只读取安装元数据和固定纯数据位置；发现过程零进程、零网络。
use super::read_json;
use magumu_run_controller::{Error, Result};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// 发现的安装目录和按优先级应用的纯数据覆盖。
#[derive(Clone, Debug)]
pub struct Discovery {
    /// pi-ai/providers/data，或显式 JSON 文件。
    pub builtin: Option<PathBuf>,
    /// models-store.json 缓存。
    pub cache: Option<PathBuf>,
    /// models.json 用户覆盖；只读取元数据白名单。
    pub custom: Option<PathBuf>,
    /// Pi 内置目录生成时间，用于缓存新旧比较。
    pub generated_at: Option<String>,
    /// 版本从 package.json 读取。
    pub version: String,
}
/// 显式来源完全覆盖自动发现；目录支持 Pi agent 或安装包根。
pub fn discover(source: Option<&Path>) -> Result<Discovery> {
    if let Some(source) = source {
        if source.is_file() {
            return Ok(Discovery {
                builtin: Some(source.into()),
                cache: None,
                custom: None,
                generated_at: None,
                version: "explicit-json".into(),
            });
        }
        if source.join("package.json").is_file() {
            return package(source, None);
        }
        if source.is_dir() {
            return agent_directory(source);
        }
        return Err(Error::Configuration("Pi --source 路径不存在".into()));
    }
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from);
    let agent = std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| expand_home(path, home.as_deref()))
        .or_else(|| home.as_ref().map(|home| home.join(".pi/agent")));
    if let Some(root) =
        std::env::var_os("PI_PACKAGE_DIR").filter(|value| !value.is_empty())
    {
        let root = expand_home(PathBuf::from(root), home.as_deref());
        let metadata = read_json(&root.join("package.json"))?;
        let configured_agent = if std::env::var_os("PI_CODING_AGENT_DIR")
            .is_some_and(|value| !value.is_empty())
        {
            agent
        } else {
            home.as_ref().map(|home| {
                home.join(
                    metadata["piConfig"]["configDir"].as_str().unwrap_or(".pi"),
                )
                .join("agent")
            })
        };
        // Pi显式包目录（包括Nix/Guix）优先于PATH，且不执行包中的任何代码。
        return package(&root, configured_agent.as_deref());
    }
    let mut candidates = BTreeSet::new();
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            let executable =
                directory.join(if cfg!(windows) { "pi.cmd" } else { "pi" });
            if let Ok(real) = executable.canonicalize() {
                for ancestor in real.ancestors().skip(1).take(7) {
                    if ancestor.join("package.json").is_file()
                        && let Ok(meta) =
                            read_json(&ancestor.join("package.json"))
                        && meta["name"].as_str().is_some_and(is_pi_package)
                    {
                        candidates.insert(ancestor.to_path_buf());
                        break;
                    }
                }
            }
            // npm 全局 shim 在 Windows 为普通脚本，读取相邻安装元数据。
            for root in [
                directory.join("node_modules"),
                directory.join("../lib/node_modules"),
            ] {
                for name in [
                    "@earendil-works/pi-coding-agent",
                    "@mariozechner/pi-coding-agent",
                ] {
                    if let Ok(path) = root.join(name).canonicalize() {
                        candidates.insert(path);
                    }
                }
            }
        }
    }
    if candidates.len() > 1 {
        return Err(Error::Configuration(format!(
            "发现多个 Pi 安装，请用 --source 选择：{}",
            candidates
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        )));
    }
    if let Some(package_path) = candidates.first() {
        let metadata = read_json(&package_path.join("package.json"))?;
        let agent = if std::env::var_os("PI_CODING_AGENT_DIR")
            .is_some_and(|value| !value.is_empty())
        {
            agent
        } else {
            home.as_ref().map(|home| {
                home.join(
                    metadata["piConfig"]["configDir"].as_str().unwrap_or(".pi"),
                )
                .join("agent")
            })
        };
        return package(package_path, agent.as_deref());
    }
    if let Some(agent) = agent {
        return agent_directory(&agent);
    }
    Err(Error::Configuration(
        "未发现 Pi；可用 --source 指定纯数据".into(),
    ))
}
fn expand_home(path: PathBuf, home: Option<&Path>) -> PathBuf {
    if let Ok(tail) = path.strip_prefix("~")
        && let Some(home) = home
    {
        return home.join(tail);
    }
    path
}
fn is_pi_package(name: &str) -> bool {
    matches!(
        name,
        "@earendil-works/pi-coding-agent" | "@mariozechner/pi-coding-agent"
    )
}
fn present(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}
fn agent_directory(path: &Path) -> Result<Discovery> {
    let cache = present(path.join("models-store.json"));
    let custom = present(path.join("models.json"));
    if cache.is_none() && custom.is_none() {
        return Err(Error::Configuration(
            "未发现 Pi 安装、models-store.json 或 models.json；未下载任何数据"
                .into(),
        ));
    }
    Ok(Discovery {
        builtin: None,
        cache,
        custom,
        generated_at: None,
        version: "agent-data".into(),
    })
}
fn package(path: &Path, agent: Option<&Path>) -> Result<Discovery> {
    let meta = read_json(&path.join("package.json"))?;
    if !meta["name"].as_str().is_some_and(is_pi_package) {
        return Err(Error::Configuration("--source 不是 Pi 安装包".into()));
    }
    if meta["version"].as_str() != Some("1.5.2") {
        return Err(Error::Configuration(
            concat!(
                "当前支持Pi1.5.2安装包；其他版本可用--source选择纯JSON数据，",
                "不会执行安装包代码",
            )
            .into(),
        ));
    }
    let mut data = None;
    for scope in ["@earendil-works", "@mariozechner"] {
        for modules in [
            path.join("node_modules"),
            path.parent()
                .and_then(Path::parent)
                .unwrap_or(path)
                .to_path_buf(),
        ] {
            let candidate =
                modules.join(scope).join("pi-ai/dist/providers/data");
            if candidate.join(".manifest.json").is_file() {
                data = Some(candidate);
            }
        }
    }
    let data = data.ok_or_else(|| {
        Error::Configuration(
            "Pi 安装缺少纯数据 providers/data；拒绝执行或解析任意 JS".into(),
        )
    })?;
    let manifest = read_json(&data.join(".manifest.json"))?;
    Ok(Discovery {
        builtin: Some(data),
        cache: agent.and_then(|p| present(p.join("models-store.json"))),
        custom: agent.and_then(|p| present(p.join("models.json"))),
        generated_at: manifest["generatedAt"].as_str().map(str::to_owned),
        version: meta["version"].as_str().unwrap_or("unknown").into(),
    })
}
