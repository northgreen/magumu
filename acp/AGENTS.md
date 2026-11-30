# ACP 宿主边界

`magumu_acp`只链接协议声明、原agent、core宿主及稳定原生加载器。
官方ACP SDK仅作为本包测试依赖；生产SDK与协议状态机位于`acp-module/`

`backend.rs`只把受信external_agents接入原execution/v2目录，不注册Model。
每次真实Run惰性加载邻接`magumu_acp_module`动态库，创建原Run子调用域。
该子域须在模块退役前关闭，释放observer/v2取消订阅及导出代码租约。
`component.rs`保留可信CLI的acp_provider/v1入口，同样使用独立协议调用域

`endpoint.rs`拥有子进程、stderr排空任务和原external_child资源回执。
argv直接执行、env_clear后只注入明确环境引用；取消先按协议收尾，再终止进程组，
通过ExternalChild.reap提交真实终态CPU及释放责任。资源始终归原Application。
`stdio.rs`在Unix使用可取消AsyncFd，关闭恢复原stdio标志，没有永久blocking读线程。
其他平台的stdio能力当前明确报Configuration错误，尚无实机验收

`loader.rs`只加载可执行程序邻接动态库，可信MAGUMU_ACP_MODULE可显式覆盖路径。
每条连接隔离模块根和acp/v1的发布Realm，宿主附件等能力仍沿原全局目录解析。
同根同时加载的连接有各自所有权树；关闭一条连接不会撤销另一条连接的发布。
加载不会建立第二Application/Actor/权限/Journal；每次调用必须排空协议、子域、
组件和模块服务，再检查live_instances并释放映像。普通配置/schema发现不调用加载器

`serve.rs`是可注入拥有型管道的验收入口；`examples/sdk_peer.rs`为独立官方SDK进程。
`app/tests/pty_acp.py`验证真实终端等待授权时double-Esc取消并回收子进程。
测试只用临时HOME/XDG、本地回环及合成数据；禁止真实密钥和付费网络。
构建共用根target、CARGO_BUILD_JOBS=1及工作区父目录build.lock，运行固定宿主时锁外执行。
物理卸载须核对live_instances、临时映像删除、Linux映射及最终live_endpoints
