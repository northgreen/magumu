# 发布与安装

读者：准备构建发行物、验证清单或安装 `magumu` 的人。
开发期直接运行 `cargo run -p magumu -- --memory`；本文件描述发行路径。

## 1. 发行物组成

一次发布包含：

- 两个二进制：`magumu`、`magumu-diagram-worker`
- 官方动态模块：Lua 语言、工具展示器、主题、语法、VCS、MCP、ACP、文档格式
- 资源：示例配置、角色、提示词、预设、组件清单、工具定义、主题文件
- 文档：根 README、应用与 TUI 说明、`doc/` 下的说明文档
- 生成物：配置 Schema 与中文参考
- `release-manifest.json`：文件集合、权限、SHA-256 与模块接口身份

## 2. 发布规格

`app/distribution.json` 是唯一发布规格：

| 字段 | 作用 |
|---|---|
| `packages` | `cargo build` 的包列表 |
| `binaries` | 安装到发布根的两个可执行文件 |
| `modules` | 动态模块的文件名、role 与接口身份 |
| `module_manifests` | 需要改写模块相对路径的清单，例如 Lua runtime |
| `resources` | 源路径到发布路径的复制表 |
| `documents` | 发布文档的 glob；`doc/` 前缀在装配时映射到 `docs/` |
| `generated` | 由 Schema/参考导出生成的 `schema`、`reference` |

新增模块、资源或文档时同步修改该文件。漏写会让发布物缺少文件；
多写不存在的路径会让装配直接失败。

## 3. 构建发布物

Linux/macOS：

```sh
app/package.sh /path/to/release
```

Windows：

```powershell
app/package.ps1 D:\path\to\release
```

脚本行为：

1. 要求发布目录尚不存在或为空。
2. 使用唯一共享根 `target`，编译由Cargo协调，拒绝自定义 `CARGO_TARGET_DIR`。
3. 检查目标盘至少有 10 GiB 可用空间。
4. 刷新清单内包的源文件时间戳，让共享 target 按当前工作区重建。
5. 构建 `packages` 列表；`MAGUMU_PROFILE=dev` 可选 debug 构件。
6. 导出完整 Schema 与各段 Schema：
   `agent`、`theme`、`knowledge`、`keymap`、`startup`、`skills`、`documents`。
7. 导出 `config docs` 参考。
8. 调用 `app/release_inventory.py package` 装配、写清单并自校验。

## 4. 校验发布物

```sh
python3 app/release_inventory.py verify /path/to/release
```

校验内容：

- 清单格式与文件记录
- 文件集合、权限与 SHA-256
- 模块接口身份与路径
- 清单外的文件或目录
- `release-manifest.json` 自身

发布目录必须保持清单描述的原样。手工增删文件会让 `verify` 失败。

## 5. 安装

```sh
python3 app/install.py install --prefix /usr/local --release /path/to/release
```

安装器使用受管布局：

```text
/usr/local/lib/magumu/
  installation.json
  install.lock
  current -> releases/<id>
  releases/<id>/...
/usr/local/bin/magumu -> ../lib/magumu/current/magumu
/usr/local/bin/magumu-diagram-worker -> ../lib/magumu/current/magumu-diagram-worker
```

流程：

1. 校验发布物。
2. 取得安装锁，检查所有权标记与命令入口。
3. 把发布物复制到新的候选目录。
4. 在隔离 `HOME`/`XDG_*`/`TMPDIR` 中运行候选，校验 Schema、ABI 与模块探测。
5. 原子切换 `current`，同步目录项。
6. 保留旧 release，供仍在运行的进程使用。

`--destdir` 用于打包暂存，路径按 `DESTDIR + PREFIX` 计算。卸载：

```sh
python3 app/install.py uninstall --prefix /usr/local
```

卸载前会校验每个受管 release，只删除清单内文件；检测到额外内容时保留现场并报错。

## 6. 生成物

Schema 与参考文档由程序导出，不手工维护：

```sh
cargo run -p magumu -- config schema --out dist/schema/application.schema.json
cargo run -p magumu -- config schema --component agent --out dist/schema/agent.schema.json
cargo run -p magumu -- config docs --out dist/reference
```

`dist/` 被 Git 忽略。发版时由打包脚本在临时目录重新生成，再放进发布物。

## 7. 文档分发

`documents` 中的 glob 决定哪些文档进入发布包。装配时：

- `doc/app/*.md` → `docs/app/*.md`
- `doc/tui/*.md` → `docs/tui/*.md`
- `doc/overview/*.md` → `docs/overview/*.md`
- 根 `README.org` → `docs/README.org`

新增总览、指南或排错文档后，把对应 glob 加入 `documents`，否则安装包中缺少这些文件。
`doc/README.md` 是文档索引，适合一起分发。

## 8. 平台与路径

- 动态模块文件名按构建平台选择 `.so`、`.dylib` 或 `.dll`。
- 模块统一放在 `modules/`，`module_manifests` 中的相对路径由装配脚本重写。
- `install.py` 使用 `fcntl`，面向 Unix；Windows 打包使用 PowerShell 脚本。
- 安装器与 `release_inventory.py` 随发布包分发到 `installer/`。

## 9. 发布前检查

- [ ] `make check` 通过
- [ ] `cargo test -p magumu` 与相关 PTY 通过
- [ ] 新增模块、资源、文档已加入 `app/distribution.json`
- [ ] `python3 app/release_inventory.py verify <release>` 通过
- [ ] `python3 app/tests/local_install.py` 通过
- [ ] 安装后 `magumu modules verify` 通过
- [ ] 安装目录无清单外文件
