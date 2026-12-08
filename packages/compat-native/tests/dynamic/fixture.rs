//! 共享依赖缓存，仅回收本次唯一包名产生的产物。
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// 固定宿主哈希与测试独占产物集合，不拥有共享依赖缓存
pub struct Fixture {
    directory: tempfile::TempDir,
    target: PathBuf,
    packages: Vec<String>,
    host: PathBuf,
    hash: Vec<u8>,
}

impl Fixture {
    /// 子进程私有临时目录；调用者等待子进程退出后才可销毁 Fixture
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    /// 固定当前宿主二进制哈希，随后构建模块不得改变此宿主
    pub fn new() -> Self {
        let host = std::env::current_exe().unwrap();
        Self {
            directory: tempfile::tempdir().unwrap(),
            target: std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .ancestors()
                        .nth(2)
                        .unwrap()
                        .join("target")
                }),
            packages: Vec::new(),
            hash: Sha256::digest(std::fs::read(&host).unwrap()).to_vec(),
            host,
        }
    }

    /// 用独有包名前缀离线构建未知模块并复制到私有目录，随后核对宿主未变
    /// 根 target 中仅本 fixture 的包产物归自己回收，依赖缓存保持共享
    #[allow(dead_code, reason = "各集成测试按需选择普通或共享依赖构建")]
    pub fn build(&mut self, label: &str, source: &str) -> (PathBuf, String) {
        self.build_with_dependencies(label, source, "")
    }

    /// 共享业务测试显式引用正式 crate，不复制业务源码到模块
    pub fn build_with_dependencies(
        &mut self,
        label: &str,
        source: &str,
        dependencies: &str,
    ) -> (PathBuf, String) {
        // 随机临时目录名给包和库建立独有前缀，不会清理其他测试的模块。
        let suffix =
            self.directory.path().file_name().unwrap().to_string_lossy();
        let package = format!(
            "native_review_{}_{}",
            suffix.trim_start_matches('.'),
            label
        );
        self.packages.push(package.clone());
        let directory = self.directory.path().join(label);
        std::fs::create_dir(&directory).unwrap();
        let packages = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let workspace = packages.parent().unwrap();
        let manifest = format!(
            r#"[package]
name={package:?}
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="module.rs"
[dependencies]
composition_native={{path={native:?}}}
composition_compat={{path={compat:?}}}
{dependencies}
[profile.dev]
debug=0
incremental=false
"#,
            native = packages.join("compat-native"),
            compat = packages.join("compat"),
        );
        std::fs::write(directory.join("Cargo.toml"), manifest).unwrap();
        std::fs::copy(
            workspace.join("Cargo.lock"),
            directory.join("Cargo.lock"),
        )
        .unwrap();
        std::fs::write(directory.join("module.rs"), source).unwrap();
        let output = Command::new("cargo")
            .args(["build", "--offline", "--manifest-path"])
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
        assert_eq!(
            self.hash,
            Sha256::digest(std::fs::read(&self.host).unwrap()).to_vec(),
            "宿主二进制被重编译"
        );
        let filename = format!(
            "{}{package}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let path = directory.join(&filename);
        std::fs::copy(self.target.join("debug").join(filename), &path).unwrap();
        (path, package)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // 调用者先等待隔离子进程退出，确保没有仍加载的库；失败构建同样回收。
        // 依赖 .rlib/.rmeta 和共享 build/ 不属于本 fixture，不能按时间批量删除。
        for directory in ["debug", "debug/deps", "debug/.fingerprint"] {
            let Ok(entries) = std::fs::read_dir(self.target.join(directory))
            else {
                continue;
            };
            for entry in entries {
                let entry = entry.unwrap();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let owned = self.packages.iter().any(|package| {
                    let name = name.strip_prefix("lib").unwrap_or(&name);
                    name.strip_prefix(package).is_some_and(|tail| {
                        tail.starts_with('.') || tail.starts_with('-')
                    })
                });
                if !owned {
                    continue;
                }
                let path = entry.path();
                let result = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                if let Err(error) = result {
                    eprintln!(
                        "无法回收本次动态测试产物 {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
}
