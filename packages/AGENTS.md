# 源码目录

`packages/` 收纳工作区的 36 个 Cargo 包及共享测试源码 `test-support/`。各包的职责、接口与验证入口见各自的 `AGENTS.md`；完整地图见根目录的 `doc/dev/overview/REPO_MAP.org`。

根 `Cargo.toml` 统一声明成员和共享依赖，`Cargo.lock` 与共享 `target/` 位于仓库根目录。包名与 `cargo -p` 命令保持原样，开发和验证命令从仓库根目录运行；直接文件入口使用 `packages/<包目录>/` 路径。

`doc/`、`scripts/`、`rules/` 和 `rule-tests/` 继续位于仓库根目录。包内链接按文件位置指向根文档，兄弟包之间沿用现有相对关系。

`perf-meter/` 是独立 C17/汇编性能参考包，单独构建并拥有负载清单与校验，
不加入 Cargo 成员；规则见 `perf-meter/AGENTS.md`。
