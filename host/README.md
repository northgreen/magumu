# 应用组件宿主

composition_host提供agent与TUI共用的组件装配入口，
基于composition_core与composition_compat，不增加第二套服务容器

在Tokio LocalSet中使用：

1. 创建Application并调用start
2. 使用provide发布带Contract的Object，或使用mount挂载兼容层生成的Component
3. 使用scope声明所需接口，通过require/call取得并调用受管对象
4. 操作完成后显式close作用域；提供者退役使用Service::retire
5. 应用所有者调用shutdown，回收组件树、运行时及执行器

Application可以克隆，所有克隆共享同一Runtime、Executor与目录。它不复制业务状态；Coordinator与Desktop仍由各自单写者管理

`provide_with`声明提供者依赖；`provide_in`、`scope_in`明确指定所有权父级。
`provide_bundle_in`让同一状态权威发布多个契约门面，不复制内部状态。
`request_shutdown`只发送根停止信号，最终退役及执行器关闭仍由应用所有者
调用`shutdown`

## 声明、准备与调用

普通Rust组件使用`#[derive(Component)]`声明inject和input字段，
由`install`或`install_in`调用`ComponentAssembly::prepare`。
prepare只校验和固定身份，不执行业务方法；真正激活时才解析依赖、初始化及导出。
接口宏生成的客户端核对完整指纹，每次调用的回执由真实caller的Scope接管

跨语言装配用`prepare_assembly`冻结整树工厂、独立inputs及完整契约；
`PreparedGraph::install_in`等待所有后代就绪，失败回收新树。
候选替换先在独立realm激活，再通过core的cutover原子切换发现；
服务发现不会隐式迁移业务状态。稳定状态权威使用显式冻结、排空和连续性协议，
保留原服务签发者，不通过复制Rc或重放Run重建状态

## 代次与清理

Object的owner负责执行代码存活，origin标识原签发者；Scope负责调用资源记账。
克隆句柄不把旧对象重新绑定到当前同名服务，旧epoch失效时调用明确失败。
CallLease只在执行期间钉住代码，不授予提供者的目录权限

Scope最后句柄Drop只提交dispose；显式`close`才等待树排空。
超时和取消只结束观察，已接受获取与逆操作仍归core推进。
清理失败保留Faulted及旧依赖，不能报告为干净关闭

依赖代次、副作用回执和在途调用使用core原有规则。局部装配与清理不等待全局settle，避免被无关长调用阻塞。正常关闭后资源释放；清理失败返回错误，不强制卸载仍有原生回执的组件

测试：`cargo test -p composition_host`
