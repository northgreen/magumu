# ACP v1 双向stdio

magumu使用官方Rust SDK `agent-client-protocol=5.6.1`及固定
schema1.22.0，采用稳定v1。预览 v2 和 HTTP 传输均未提供

官方SDK由独立`magumu_acp_module`动态库提供，须随官方发布清单一起分发。
Linux为`libmagumu_acp_module.so`，macOS为`libmagumu_acp_module.dylib`，
Windows为`magumu_acp_module.dll`。生产app只从`release-manifest.json`的
`magumu_acp_module`登记取得路径和SHA-256，在冻结映像上核对摘要后才执行DLL。
环境变量及项目同名库均无加载后备。缺清单、缺登记和缺文件保留明确错误分类；
普通配置及Schema发现无需加载它。开发宿主可显式传入ModuleLocation用于隔离验收

宿主只保留拥有型字节传输、真实子进程责任及原Coordinator执行桥，生产依赖图
没有ACP SDK。动态库在自己的专属Tokio线程运行协议；任务、权限、附件和Journal
仍来自唯一宿主。Unix stdio为可唤醒的非阻塞管道，静默输入也能随父根关闭回收；
Windows stdio通过拥有型IO工作线程投影同步管道/标准句柄；取消覆盖提交竞态，
父关闭等待真实线程join和句柄释放，标准句柄原件仍归进程所有

## magumu作为Agent

```sh
magumu --acp-stdio --workspace /可信项目 --config /用户配置.json
```

stdout独占协议；诊断沿既有日志路径。客户端session/new创建独立Agent，
cwd必须位于启动workspace规范根之内。每条连接隔离session映射，拒绝其他
连接的ID。没有持久客户端身份映射，因此未协商loadSession

Prompt经同一Client/Coordinator创建真实ConversationTurn和Run，复用角色、权限、工具、
资源与Journal检查点。支持文字和受限PNG/JPEG/WebP图片输入；图片进入既有
AttachmentStore。回复提供文字增量、工具开始/更新及结构结果、人工批准和终态

permission只提供allow_once/reject_once，未知回答拒绝。session/cancel先唤醒
授权等待，再取消真实Run；Prompt终态等待已接受工具收尾及Journal确认。
断连同样排空本连接的执行。任意提问缺少稳定ACP v1映射时取消当前任务

## magumu作为客户端

配置中声明独立完整Agent提供者，和providers模型目录分开：

```json
{
  "roles": [
    {"name": "external", "system_prompt": "完成用户任务", "tools": []}
  ],
  "providers": [],
  "external_agents": {
    "example": {
      "program": "/绝对路径/example-agent",
      "args": ["--stdio"],
      "env": {"API_TOKEN": "EXAMPLE_API_TOKEN"}
    }
  }
}
```

```sh
magumu --config /用户配置.json --workspace /可信项目 --external-agent example
```

`--external-agent`显式创建完整执行主体；也可由可信Client提交
`CreateExternalAgent`。普通TUI正文在空闲时创建ConversationTurn，忙时进入FIFO插话；
文字和带 remote_reported 标记的
工具卡片沿原界面显示。远端文字保留在原会话，Journal恢复不会自动重放Prompt

每次Run建立受管子进程和新ACP会话，把本Agent先前正文作为显式用户层历史数据
发送；原历史保留在宿主Journal。当前没有外部会话持久恢复、远端mode/model选择
入口。`/model`和`--model`属于本地模型，外部执行主体明确拒绝该切换

外部Agent有自己的system。公共运行规范、角色说明和宿主历史通过用户层host
guidance传送，不能宣称已经替换外部system；宿主内部权限仍由宿主强制执行

## 信任及边界

- 用户配置使用无版本 JSONC，未知字段、重复键、相对 program 及非法 env 映射拒绝
- 外部 backend 的显式 Task 在付费生成前返回 TaskCompletionUnavailable；
  当前完成通道仅支持宿主本地模型工具循环
- 项目配置沿宿主信任入口加载；装配保持静态，普通轮次调度后才启动外部执行
- program+argv直接执行，env_clear后只转交env中明确引用的变量，无隐式HOME、
  PATH或宿主模型密钥继承。外部程序需要的运行环境必须由用户显式声明
- 外部权限统一使用`acp.bridge`，字段包含provider、kind、raw_input；默认拒绝。
  角色须显式允许该工具并具备execute权限，实时Policy继续检查字段规则、任务上限、
  人工回答和原lease。标题、可选name和远端kind无法冒充本地工具身份
- 远端工具事件只是remote_reported数据，不是本地执行证明。受信外部进程仍可
  自行使用操作系统IO，协议批准不是OS沙箱
- fs读写、terminal回调和MCP均未声明能力；这些请求默认拒绝，无法借此任意访问路径
- 客户端取消先发送所有待决permission的cancelled回答，再发送session/cancel。
  若远端拒绝收尾，等待2秒后终止并回收所拥有进程树，再交还执行结果
- 真实子进程登记到原Run资源监控，回收后同步提交终态资源事实；连接关闭不冒充回收
- 输入帧限16MiB，外部stdout污染、坏信封、跨会话更新及崩溃均使Run失败。
  含副作用Prompt绝不自动重放。音频、资源引用和图片输出当前明确拒绝

## 本地验收

`acp/tests`使用独立stdio假Agent及官方SDK客户端，覆盖真实Run、默认拒绝、
人工授权取消竞态、根退役、进程回收、坏JSON-RPC、超大帧、stdout污染及会话攻击。
`app/tests/acp_stdio.rs`通过真实magumu子进程与独立官方SDK互通，使用回环模型
验证图片、工具、permission、文字及Journal重开；全部零付费

`acp/examples/sdk_peer.rs`是独立官方SDK Agent进程。
`official_sdk_subprocess_full_runs_and_physical_unload_eight_rounds`每轮验证
图片、文字/远端工具、权限拒绝、取消、父根关闭及意外EOF，重复8轮。
`acp/tests/provider.rs`重复8轮官方SDK客户端、真实工具及Journal原文恢复，
逐轮观察实例归零、冻结映像删除和Linux映射移除。
构建及测试使用唯一根target和JOBS=1，由Cargo自身协调；固定宿主后可晚编译DLL，
真实协议与PTY使用固定私有安装副本，用户HOME和凭据均与验收隔离

宿主和动态库须来自同一份公开DTO源码。当前Command为v9、Snapshot为v6；
`module_coordinator/v2`和`module_coordinator_session/v2`携带当前DTO类型表，
内部`agent.acp/v2`入口引用该连接session；对外ACP协议仍采用官方稳定v1。
ServiceRef在跨ABI接收对象时核对完整指纹，版本混用返回
`ContractMismatch("portable reference")`。`cargo test --workspace`的测试产物
无法保证显式定位路径中的动态库同步更新，开发验收须显式构建实际加载的cdylib；
`cargo build --examples`仅选择示例目标。
刷新当前工作树相关crate入口mtime，由Cargo自身协调，并按顺序运行：

```sh
cargo build -p magumu_acp_module
cargo build -p magumu_acp --example sdk_peer
export MAGUMU_ACP_TEST_MODULE="$CARGO_TARGET_DIR/debug/libmagumu_acp_module.so"
cargo test -p magumu_acp -- --test-threads=1
cargo test -p magumu --test acp_stdio --test editor_role -- --test-threads=1
```

上例动态库文件名用于Linux；其他平台采用本节开头的对应文件名。
backend的进程级读写锁允许普通用例并发，物理卸载用例独占装配窗口；
provider各用例也隔离进程级映射观测，单个用例内的多连接重叠继续保留。
Linux的`/proc/self/maps`断言覆盖整个测试进程，须在其他用例释放映像后核验。

`python3 app/tests/pty_acp.py`验收真实Linux终端任务、远端报告卡片、回复可见、
最小环境、子进程回收和终端恢复。Windows/macOS尚无实机验收

协议参考：
https://agentclientprotocol.com/protocol/v1/transports
https://agentclientprotocol.com/protocol/v1/cancellation
