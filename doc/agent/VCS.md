# Git / Jujutsu 工作区服务

VCS 服务通过同一 Application 的 core 能力接口提供仓库探测、状态、
隔离工作区、提交和回收。Git/JJ 共置时优先选择 JJ；空仓库使用
`commit: None`，目录没有仓库时返回 `None`。进程失败单独返回错误

## 使用与授权

正式应用从已校验的官方模块目录装配 VCS 提供者，然后通过
`vcs::Client::new(application.clone())` 调用 `status`、`list`、
`create`、`retire`。创建和回收复用 Workspace 服务的写锁与生命周期

组件调用者须通过调用 Scope 的能力授权获取目录，随后打开固定根的句柄：

- `vcs.directory/v1` → `Repository`：`probe`、`open`、`status`、
  `status_cancellable`、`list`
- `vcs.writable_directory/v1` → `WritableRepository`：`create`、
  `commit`、`retire`

只读目录无法发现写目录或把只读仓库句柄转换成写句柄。宿主须单独
授予写目录能力；句柄、取消探针和调用上下文均由 core 管理，跨语言只传
拥有型 `PathValue`、状态与受管对象。`commit` 的信息作为单个 argv，
Git 提交会先暂存全部变化；调用失败后须检查实际仓库状态，再决定后续操作

## 外置提供者入口

外置 Rust 模块可使用：

```rust
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<
        magumu_vcs_provider::ProcessProvider,
    >()
}
composition_native::export_module!(module);
```

宿主通过 `NativeLibrary::open_versioned` 加载模块，再通过
`prepare_component_module` / `install_prepared` 安装其两个目录契约。
`ProcessProviderInputs {}` 没有输入依赖，后端进程和锁留在提供者侧。
已有外置提供者安装后，`vcs::install` 保留其实现并核对完整契约指纹。
缺少模块时只安装返回 `OfficialVcsModuleMissing` 的门面，宿主没有静态后备进程实现。
Lua 也通过相同公开契约调用仓库对象，无专用语言绑定。
可运行参考见 `vcs-provider/tests/vcs_native.rs`、`orchestration/tests/vcs_lua.rs`

## 实例身份与回收

账本位于真实公共 Git/JJ store 的 `magumu-vcs-workspaces.json`，
操作通过 `magumu-vcs.lock` 串行化。创建先落盘意图，再独占创建目标目录，
记录预留目录身份，进程结束后绑定目标目录和真实 Git admin / JJ
`working_copy` 目录身份。Unix 记录设备与 inode，Windows 记录卷与文件索引

回收要求账本登记的名字、原生路径、目标目录及管理目录实例均匹配同一公共
store；JJ 还按登记名称查询真实工作区根目录。移动 A 到 B 后在原 A 创建
同仓库工作区，旧授权会返回 `NotManaged`，A 与 B 均保留。
空目录同样须核对预留实例，禁止依据“同名路径为空”授予删除权限

脏工作区、未跟踪文件及 ignored 用户文件均阻止删除。创建取消先终止并
wait 子进程、回收输出线程，再以独立取消域收尾。已完成的回收准入后完整
等待，防止在 JJ forget 与目录移除之间被调用者取消切断

这些检查覆盖顺序替换，并在破坏性操作前再次核验身份。外部进程仍可在
核验和删除之间竞态改名；本实现没有跨进程文件系统原子删除隔离保证。
需要回收期间保持外部工作区管理操作静止

## 错误与恢复

- `DestinationExists`：目标已经存在，含悬空符号链接
- `NotManaged`：授权或实例身份发生变化；保留目标、移动目录和原账本
- `Dirty`：发现工作区变化、未跟踪或 ignored 文件；保留用户文件
- `CleanupRequired(PathValue)`：部分创建的归属证据欠缺或收尾失败；
  保留目录和账本供用户核查，禁止猜测并强删
- `Cancelled`：取消已确认；进程已等待结束，安全收尾完成后才返回
- `InvalidOutput`：机器输出或持久账本格式错误，含旧开发版字符串路径账本
- `MissingExecutable`、`Process { program, code, stderr }`、`Io`：
  保留可执行程序、退出码、诊断和 I/O 错误的独立语义

账本路径复用 `PathValue::Unix { bytes }` / `Windows { units }`，
Unix 非 UTF-8 字节与 Windows UTF-16 单元保持原样；外平台路径、NUL、
相对路径、重复登记、额外字段及缺失身份状态明确拒绝。旧开发账本须人工
核查后处理，服务没有静默迁移或按路径猜测授权的分支。
JJ 目标通过原生 cwd 与 `.` 参数创建，避免 CLI 的 UTF-8 argv 限制；
JJ 机器路径和 NUL 分隔文件列表按原始 Unix 字节解析
