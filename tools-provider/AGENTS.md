# 工具合同与运行提供者

包名 `magumu_tools_provider`，Rust 2024。职责基准：2026-12-03。

## 职责与 feature

默认 feature 为空，提供工具领域数据及受管能力合同。
`runtime` 启用文件、进程、附件、LSP 和 Lua 工具实现及所需依赖。
消费者按实际用途显式选择 feature。

- `spec`、`permission`：ToolSpec、权限数据和工具默认规则的唯一声明。
- `workspace`、`vcs`、`lsp`、`lua`、`attachments`：领域合同、错误与设置。
- `capabilities`、`hosting`、`resources`：执行、工厂、生命周期和资源记账合同。
- `runtime`：真实工具目录、注册与运行实现。

规则求值、角色授权、审批和 Run 租约归 `magumu_orchestration`。
工具实现通过受管能力请求授权和资源，app 持有最终装配权。
依赖 agent 中立内容类型、compat/host/config 设施；领域实现保持独立于外围业务状态。

## 执行约束

`hosting::Factory` 发布固定代次 `Binding`；LSP 会话带显式生命周期能力。
app 装配唯一附件存储，模型只获授读取能力。平台剪贴板归 TUI。
路径经 `compat::path::PathValue` 传递，原生编码无损，异平台转换明确拒绝。

工具在工作区锁之后复核实时权限、父 ceiling、lease 和注册代次。
Lua 准备完成后再次复核，撤权唤醒等待者。进程使用 program/args，输出有界，
取消须终止并回收进程树与调用 Scope。文件写入精确校验预期内容，失败保留类型与部分副作用说明。

工具默认规则只声明领域需求；最终策略由外围裁决。
工具结果进入数据和事件，终端输出由界面所有者处理。

## 验证入口

```sh
cargo check -p magumu_tools_provider --lib --no-default-features
cargo test -p magumu_tools_provider --features runtime
```

默认合同独立验证；runtime 另验真实进程、文件、附件、LSP 与 Lua 的生命周期。
测试使用临时目录与本地服务，构建按根共享 target 与统一锁协调。

TODO：源码冻结后复核默认合同的独立链接边界、app 工厂到外围目录的完整接线及锁后授权和取消回收路径。
