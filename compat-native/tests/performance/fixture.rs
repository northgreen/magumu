//! 本验收独占包、源码和产物；固定宿主在任何晚编译前计算哈希
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// 固定宿主及唯一包产物的所有权守卫
pub struct Fixture {
    directory: tempfile::TempDir,
    target: PathBuf,
    packages: Vec<String>,
    host: PathBuf,
    hash: String,
}
impl Fixture {
    /// 在晚编译前固定当前进程可执行文件的SHA256
    pub fn new() -> Self {
        let host = std::env::current_exe().unwrap();
        let hash =
            format!("{:x}", Sha256::digest(std::fs::read(&host).unwrap()));
        println!("FIXED_HOST {} sha256={hash}", host.display());
        Self {
            directory: tempfile::tempdir().unwrap(),
            target: std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .parent()
                        .unwrap()
                        .join("target")
                }),
            packages: vec![],
            host,
            hash,
        }
    }
    /// 离线构建独占cdylib，业务模式仅给模块添加共享业务依赖
    pub fn build(
        &mut self,
        label: &str,
        source: &str,
        business: bool,
    ) -> PathBuf {
        let suffix =
            self.directory.path().file_name().unwrap().to_string_lossy();
        let package = format!(
            "runtime_measure_{}_{label}",
            suffix.trim_start_matches('.')
        );
        self.packages.push(package.clone());
        let directory = self.directory.path().join(label);
        std::fs::create_dir(&directory).unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let extra = if business {
            // grammar 只链接到晚编译的展示模块；未知宿主仍只依赖通用 ABI。
            format!(
                "magumu_tool_presenter={{path={:?}}}\n\
                 magumu_syntax_engine={{path={:?}}}\n",
                root.join("tool-presenter"),
                root.join("syntax-engine"),
            )
        } else {
            String::new()
        };
        let manifest = format!(
            "[package]\nname={package:?}\nversion=\"0.1.0\"\nedition=\"2024\"\n\
             [lib]\ncrate-type=[\"cdylib\"]\npath=\"module.rs\"\n\
             [dependencies]\ncomposition_native={{path={:?}}}\n\
             composition_compat={{path={:?}}}\n{extra}\
             [profile.dev]\ndebug=0\nincremental=false\n",
            root.join("compat-native"),
            root.join("compat"),
        );
        std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
        std::fs::write(directory.join("module.rs"), source).unwrap();
        let output = Command::new("rtk")
            .args(["proxy", "cargo", "build", "--offline", "--manifest-path"])
            .arg(directory.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&self.target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        self.check_host();
        let filename = format!(
            "{}{package}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let path = directory.join(&filename);
        std::fs::copy(self.target.join("debug").join(filename), &path).unwrap();
        println!(
            "LATE_MODULE {} sha256={:x}",
            path.display(),
            Sha256::digest(std::fs::read(&path).unwrap())
        );
        path
    }
    /// 核对同一宿主文件未在晚编译或调用期间变化
    pub fn check_host(&self) {
        assert_eq!(
            self.hash,
            format!("{:x}", Sha256::digest(std::fs::read(&self.host).unwrap()))
        );
        println!("UNCHANGED_HOST sha256={}", self.hash);
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        for directory in ["debug", "debug/deps", "debug/.fingerprint"] {
            let Ok(entries) = std::fs::read_dir(self.target.join(directory))
            else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let owned = self.packages.iter().any(|package| {
                    name.strip_prefix("lib")
                        .unwrap_or(&name)
                        .strip_prefix(package)
                        .is_some_and(|tail| {
                            tail.starts_with('.') || tail.starts_with('-')
                        })
                });
                if owned {
                    let path = entry.path();
                    if path.is_dir() {
                        std::fs::remove_dir_all(path).unwrap();
                    } else {
                        std::fs::remove_file(path).unwrap();
                    }
                }
            }
        }
    }
}
