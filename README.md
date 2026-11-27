# magumu

从旧 `next-agents` 数据目录升级时，先运行 `magumu migrate --dry-run`。
确认清单后显式 `--apply`，项目目录附加 `--project PATH`；
旧历史原件保留。详见[迁移说明](app/MIGRATION.md)

Rust 多 agent 运行时，提供全屏终端调度台、按角色区分的提示词与工具，以及可动态加载的嵌入式 Lua 组件

## 运行

```sh
# 无模型时打开配置引导，内存历史不生成模拟回复
cargo run -p magumu -- --memory

# 使用角色提示词文件及持久化工作区历史
cargo run -p magumu -- --config app/config.example.json

# 无界面启动（先在配置中接入模型）
cargo run -p magumu -- --config app/config.example.json --memory --headless --prompt "检查当前工作区"
```

模型须显式配置；无模型生成返回 `NoAvailableModel`。目录导入、配置说明和接入方法见[应用指南](app/README.md)及[模型目录](app/MODELS.md)

运行诊断默认使用平台用户状态目录，Linux 为
`~/.local/state/magumu/logs/diagnostic.jsonl`（可由 XDG 状态目录覆盖）
日志独立于业务历史，按大小轮转；使用 `--log-dir PATH --log-level debug` 调整，
`--no-log` 关闭，详见[诊断日志说明](app/README.md#运行诊断日志)

## 多 agent 协作

- 创建具有独立角色、模型、会话和工作区的 agent
- 在 TUI 中创建、分配、排队、暂停、取消和交接任务
- 验收结果后再完成任务，也可以退回返工
- 在统一收件箱中处理所有 agent 的授权与提问
- 按角色同时限制模型可见工具和实际执行权限
- 保留原始历史，通过带来源引用的摘要压缩模型上下文
- 运行时注册可信 Lua 工具，无需启动独立进程或把解释器移到工作线程

Alt+1 查看 agent，Alt+2 查看任务，Alt+3 打开收件箱，Alt+4 查看运行时，F9 查看命令。默认不绑定 F1～F4。在输入框直接输入任务即可交给当前 agent；使用 `/agent 审查员 reviewer` 添加只读审查 agent。Ctrl+D 关闭运行时并恢复终端

界面采用 Buffer / Window / Tab 框架：同一内容可以多窗口展示，独立滚动和光标；
窗口支持横纵分割、平铺与浮动转换，Tab 可自由组合内容

按 Ctrl+W 后接 v/s 分割、w 切换焦点、f 切换浮动、c 关闭视图、t 新建 Tab、
n/p 切换 Tab、i 回到输入。关闭视图不删除 Buffer，
具体操作见 [TUI 指南](tui/README.md#窗口与-tab)

指南：[agent 运行时](agent/README.md) · [TUI](tui/README.md) · [组合内核](core/README.md) · [语言兼容层](compat/README.md) · [语言支持组件](language-lua/README.md)

语言运行时也可动态加载：宿主不链接Lua解释器，先构建`composition_language_lua`并通过backend目标加载，再使用Lua组件和工具。替换或卸载语言发现入口不重跑现有脚本；只有显式重载业务组件才创建新状态

跨语言组件使用自描述契约、通用对象和自动导出宏，Rust与Lua双向调用无需业务类型专属绑定。已有原生服务可复用同一个Key槽；[原生动态模块](compat-native/README.md)通过稳定C ABI在固定宿主中加载新类型，新增Rust实现只需编译自己的模块。上下文、View、受管子组件、任务和流也可作为通用对象提供

agent与TUI的实际调用已接入同一个[应用组件宿主](host/README.md)：模型、上下文、工具、实时权限、工作区、Journal、界面内容、编辑器、候选及命令都使用受管服务。可在不重编译app时加载新模块，配置与运行时操作见[动态组件指南](app/components/README.md)

独立项目知识组件提供SQLite事实、意图、primer及授权检索，后台维护默认关闭。需要宿主显式装配，不随`--memory`演示自动启动；使用与数据删除边界见[项目知识指南](knowledge/README.md)

## 配置与编辑器文档

组件发布的JSON Schema同时提供字段约束和中文说明；导出与检查不会启动模型请求。

```sh
cargo run -p magumu -- config schema --out dist/schema/application.schema.json
cargo run -p magumu -- config docs --out dist/reference
cargo run -p magumu -- config check --config app/config.example.json
```

关联JSONLS后可获得字段补全、悬浮说明和诊断。
第三方配置、离线发布物与读取授权见[配置指南](app/CONFIGURATION.md)。
按需技能目录、`/skill use` 与 Pi 风格 `/skill:NAME` 见
[Skills 使用说明](app/SKILLS.md)。
显式刷新 `/v1/models` 待配置候选见[模型发现](app/MODEL_DISCOVERY.md)。
打包脚本同时安装Schema和中文参考，组件开发入口见[配置基础库](config/README.md)。

## 组件组合示例

```sh
cargo run -p example
cargo run -p example --bin components
cargo run -p example --bin lua
```

示例展示选择性监听器清理、类型化组件装配与依赖注入、提供者替换，
以及 Rust → LuaJIT → Rust 的同线程协作，见[可运行示例](example/README.md)

## 验证

```sh
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p magumu -p magumu_diagram_worker --bins
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
```

测试使用脚本模型、内存服务和本地 HTTP 服务器，不调用付费模型。LuaJIT 从内置源码构建，需要本机 C 编译工具链。已验证的工具链支持 Rust 1.90 及以上版本

组件和工具执行可信代码，不是操作系统安全沙箱。文件与命令权限约束的是受管宿主能力，外部副作用仍需独立的恢复契约
