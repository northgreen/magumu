# ACP 宿主边界

`magumu_acp`只链接协议声明、原agent、core宿主及稳定原生加载器。
官方ACP SDK仅作为本包测试依赖；生产SDK与协议状态机位于`packages/acp-module/`

`backend.rs`只把受信external_agents接入原execution/v2目录，不注册Model。
每次真实Run惰性加载宿主显式指定的`magumu_acp_module`，创建原Run子调用域。
该子域须在模块退役前关闭，释放observer/v2取消订阅及导出代码租约。
`component.rs`保留可信CLI的acp_provider/v1入口，同样使用独立协议调用域

`endpoint.rs`拥有子进程、stderr排空任务和原external_child资源回执。
argv直接执行、env_clear后只注入明确环境引用；取消先按协议收尾，再终止进程组，
通过ExternalChild.reap提交真实终态CPU及释放责任。资源始终归原Application。
`stdio.rs`在Unix使用可取消AsyncFd，关闭恢复原stdio标志，没有永久blocking读线程。
Windows使用拥有复制句柄的有界IO工作线程；CancelSynchronousIo周期重试覆盖
请求提交竞态，父关闭及端点close等待真实线程join，之后才释放端点所有权。
禁止用spawn_blocking包装永久stdin或用取消成功代替线程回收

`loader.rs::Loaded::open(app, &ModuleLocation)`只消费显式拥有型path/SHA-256，
冻结映像验证摘要后才dlopen。生产app通过Installation.module("magumu_acp_module")
取得该值；ACP库没有反向app依赖、环境发现或同名库后备。
`backend::install_with_module`及`component::run_with_module`接收同一定位值。
独立ModuleLocation::for_development只供明确选择文件的开发/测试宿主使用。
普通install没有模块定位时保留目录声明，真实Run明确报Configuration错误
每条连接隔离模块根和acp/v2的发布Realm，宿主附件等能力仍沿原全局目录解析。
backend接线先核对module_attachments/v2完整契约，再复用既有附件owner；
仅当共享域尚无provider时安装，保留MCP等组合者的附件配置和生命周期。
执行只通过原Run子scope的AttachmentsClient读取input.blocks中的图片引用，
返回typed Bytes并复用宿主的文件类型、大小、摘要和图片描述校验。
读取子scope无论成功或失败都先关闭；校验失败不启动外部进程。
禁止另建默认AttachmentStore读取或把裸存储跨ABI传递。
同根同时加载的连接有各自所有权树；关闭一条连接不会撤销另一条连接的发布。
加载不会建立第二Application/Actor/权限/Journal；每次调用必须排空协议、子域、
组件和模块服务，再检查live_instances并释放映像。普通配置/schema发现不调用加载器

`serve.rs`是可注入拥有型管道的验收入口；`examples/sdk_peer.rs`为独立官方SDK进程。
`packages/app/tests/pty_acp.py`验证真实终端等待授权时double-Esc取消并回收子进程。
测试只用临时HOME/XDG、本地回环及合成数据；禁止真实密钥和付费网络。
ACP集成测试通过MAGUMU_ACP_TEST_MODULE显式构造开发定位值；生产代码不读该变量。
Windows管道测试位于stdio/windows_worker/tests.rs；完整端点父关闭测试位于
stdio/windows/tests.rs。可交叉构建WinGNU后在Wine或Windows运行，区分模拟与实机结果
构建共用根target、CARGO_BUILD_JOBS=1及工作区父目录build.lock，运行固定宿主时锁外执行。
物理卸载须核对live_instances、临时映像删除、Linux映射及最终live_endpoints
backend的MODULE_PROCESS读写锁隔离进程级映射验收，provider用例采用同进程互斥；
用例内部的重叠连接仍须保留。Command/Snapshot升级后须显式构建当前
magumu_acp_module的cdylib，--examples仅构建示例；共享target下先刷新入口mtime。
settings核对Command v9、Snapshot v6以及两种协调器能力中的完整DTO Shape。
