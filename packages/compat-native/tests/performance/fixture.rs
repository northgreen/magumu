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
                        .ancestors()
                        .nth(2)
                        .unwrap()
                        .join("target")
                }),
            packages: vec![],
            host,
            hash,
        }
    }
    /// 晚编译独占样例或正式展示器；正式包使用根锁文件及共享产物
    pub fn build(
        &mut self,
        label: &str,
        source: &str,
        business: bool,
    ) -> PathBuf {
        let suffix =
            self.directory.path().file_name().unwrap().to_string_lossy();
        let package = if business {
            "magumu_tool_presenter_module".to_owned()
        } else {
            let package = format!(
                "runtime_measure_{}_{label}",
                suffix.trim_start_matches('.')
            );
            self.packages.push(package.clone());
            package
        };
        let directory = self.directory.path().join(label);
        std::fs::create_dir(&directory).unwrap();
        let packages = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let workspace = packages.parent().unwrap();
        let manifest_path = if business {
            workspace.join("Cargo.toml")
        } else {
            let manifest = format!(
                "[package]\nname={package:?}\nversion=\"0.1.0\"\nedition=\"2024\"\n\
             [lib]\ncrate-type=[\"cdylib\"]\npath=\"module.rs\"\n\
             [dependencies]\ncomposition_native={{path={:?}}}\n\
             composition_compat={{path={:?}}}\n\
             [profile.dev]\ndebug=0\nincremental=false\n",
                packages.join("compat-native"),
                packages.join("compat"),
            );
            let path = directory.join("Cargo.toml");
            std::fs::write(&path, manifest).unwrap();
            std::fs::write(directory.join("module.rs"), source).unwrap();
            path
        };
        let mut command = Command::new("rtk");
        command
            .args([
                "proxy",
                "cargo",
                if business { "rustc" } else { "build" },
                "--offline",
                "--manifest-path",
            ])
            .arg(manifest_path)
            .arg("--target-dir")
            .arg(&self.target);
        if business {
            // 唯一 metadata 仅传给正式模块，依赖复用共享 target。
            // 保留正式源树、装配入口及根 Cargo.lock 的依赖版本。
            command.args([
                "--locked",
                "--package",
                "magumu_tool_presenter_module",
                "--lib",
                "--message-format=json-render-diagnostics",
                "--",
            ]);
            command.arg(format!("-Cmetadata=fixture_{suffix}_{label}"));
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let artifact = if business {
            let receipt = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(|line| {
                    serde_json::from_str::<serde_json::Value>(line).unwrap()
                })
                .find(|message| {
                    message["reason"] == "compiler-artifact"
                        && message["target"]["name"] == package.as_str()
                        && message["target"]["crate_types"]
                            .as_array()
                            .is_some_and(|kinds| {
                                kinds.iter().any(|kind| kind == "cdylib")
                            })
                })
                .expect("正式模块必须返回 compiler-artifact 回执");
            assert_eq!(
                receipt["fresh"],
                serde_json::Value::Bool(false),
                "正式模块必须在宿主固定后实际编译"
            );
            println!("LATE_COMPILE {package} fresh=false metadata={suffix}");
            let filename = receipt["filenames"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|name| name.as_str())
                .find(|name| name.ends_with(std::env::consts::DLL_SUFFIX))
                .expect("正式模块回执必须包含 cdylib 产物");
            Some(PathBuf::from(filename))
        } else {
            None
        };
        self.check_host();
        let filename = format!(
            "{}{package}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let path = directory.join(&filename);
        let artifact = artifact
            .unwrap_or_else(|| self.target.join("debug").join(filename));
        std::fs::copy(artifact, &path).unwrap();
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
