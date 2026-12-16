# 工具合同与运行提供者

包名 `magumu_tools_provider`，Rust 2024。

## 职责与 feature

默认 feature 为空，提供工具领域数据及受管能力合同。
`runtime` 启用文件、进程、附件、LSP 和 Lua 工具实现及所需依赖。
消费者按实际用途显式选择 feature。

- `spec`、`permission`：ToolSpec、权限数据和工具默认规则的唯一声明。
  ToolSpec的Schema经兼容层显式JSON融合转换传输，保持原Dynamic形状、
  完整合同和跨字段错误次序；生成性质以原两遍转换作为对照。
- `workspace`、`vcs`、`lsp`、`lua`、`attachments`：领域合同、错误与设置。
- `capabilities`、`hosting`、`resources`：执行、工厂、生命周期和资源记账合同。
- `runtime`：真实工具目录、注册与运行实现。

规则求值、实时角色授权、审批和 Run 租约由 `magumu_run_controller` 管理。
会话 DTO 与公开错误视图归 `magumu_session_api`；任务、上下文和协作规则分别归各领域。
工具实现通过受管能力请求授权和资源，app 持有最终装配权。
依赖 agent 中立内容类型、compat/host/config 设施；领域实现保持独立于外围业务状态。

## 执行约束

`hosting::Factory` 发布固定代次 `Binding`；LSP 会话带显式生命周期能力。
`packages/app/src/tool_runtime.rs` 装配唯一附件存储与 runtime 工厂，模型只获授读取能力。平台剪贴板归 TUI。
路径经 `compat::path::PathValue` 传递，原生编码无损，异平台转换明确拒绝。
生产 `fs.list` 在受管工作区解析路径后，将进程内的类型化请求交给独立目录
枚举组件。工具工厂和注册代次保持原状，后续调用从受管作用域取得当前资源
实例。展示器从已记录的结果生成预览，目录变化不改变历史详情。

工具在工作区锁之后复核实时权限、父 ceiling、lease 和注册代次。
Lua 准备完成后再次复核，撤权唤醒等待者。进程使用 program/args，输出有界，
取消须终止并回收进程树与调用 Scope。文件写入精确校验预期内容，失败保留类型与部分副作用说明。

LSP 协议连接、文档版本与诊断缓存归 `runtime/lsp`。`transport.rs` 创建进程后调用
宿主签发的 `Accounting`；关闭依次终止进程树、读取终态 CPU、等待真实 reap，再核销登记。
回收后保存原PID及CPU终态，核销失败保留会话供同事实重试；确认成功后才移除。
工厂在实际调用Scope登记可移植清理回执，持有Runtime及代码owner至回收完成，
丢弃会话观察者继续沿core清理链排空。
运行侧 `packages/run-controller/src/lsp/state.rs` 持有应用级 root Scope 和记账能力，跨 Run 复用会话；
Run 结束只冻结资源观测关联。PID 出生身份、CPU 基线与采样 gate 归外围 `resources/session_*`，
工具领域只调用记账合同。长期作用域须覆盖最终 reap 和核销。

工具默认规则只声明领域需求；最终策略由外围裁决。
工具结果进入数据和事件，终端输出由界面所有者处理。

`runtime/file_read_timing` 在 `MAGUMU_PERF=1` 且 DEBUG 日志启用时记录
读取整体、路径能力、打开、定位、分页与版本复核耗时。日志仅含中立执行身份、
调用哈希及阶段数值；整体包含各子阶段，汇总时分别呈现。

## 验证入口

```sh
cargo check -p magumu_tools_provider --lib --no-default-features
cargo test -p magumu_tools_provider --features runtime
cargo test -p magumu_tools_provider --features runtime --test lsp
cargo test -p magumu_run_controller --lib resources::session
```

默认合同与 runtime 分别验证。LSP 测试使用本地协议服务，核验握手/查询取消、重连、协议错误和真实回收；
外围 session 测试核验跨 Run CPU 增量、release 冻结、采样冲突与 PID 出生身份。
测试使用临时目录与本地服务，结果以实际执行为准；构建复用根 target，
由 Cargo 自身协调。
