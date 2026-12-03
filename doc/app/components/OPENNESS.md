# 可信扩展与状态连续性

本指南使用2026年结构化协议。全产品批准开放产品接口身份，类型、实时撤权、core生命周期和代码租约仍必须通过

## 可调用入口

使用`/component trust 清单.json`批准规范路径和name，再以`/component load`加载。撤权使用`/component revoke 名称`；批准不自动执行代码

信任库只接受严格version2（全局generation及逐主体generation），旧开发版version1明确报配置错误，须移除旧批准文件后重新显式批准。进程间写者持锁重读合并，每次能力调用同步核对持久代次；另一进程撤权无需重载或后台刷新，重新批准也不能复活旧对象。清单先解析为规范路径，再按其父目录绑定相对源码，符号链接入口不能切换源码目录

|扩展面|生产接口|替换方式|
|---|---|---|
|工具授权策略|`agent.policy/v2.authorize`|完整返回`Result<AuthorizationReply>`，不能用字符串伪造Allowed或回答能力|
|上下文与恢复|`agent.context/v6`|实现project/guidance/compress/expand/search/historian全部方法；装饰器转发完整原协议|
|主题|`ui.theme_provider/v2.snapshot`|返回结构化Theme；可变主题使用v3 revision协议|
|检查点策略|`agent.journal/v2.append`|成功确认必须承担实际提交责任；原生示例写入并sync_all后才返回|
|内置调度控制门面|`agent.coordinator/v5`和`composition.authority_coordinator/v1`|经连续性协议替换，稳定Actor仍为单写者|
|未知服务与子图|`AssemblyDefinition.provides/requires`|使用任意合法、版本化Contract；无需宿主预登记产品名称|
|图管理|`ctx:capability('graph')`|inspect/define/prepare/difference/mount/replace/discard/retire/grant/revoke|
|实际产品服务|`ctx:capability('product')`|services枚举契约和真实provider/epoch，open返回实际服务Object；已打开对象同样受实时撤权约束|

单个服务可用`target.kind=service`；共享状态、多接口及真实子图使用`target.kind=assembly`。无状态策略可以直接候选替换，不必伪造状态迁移协议

`agent.policy`决定实际授权，示例中的Allowed仅用于隔离本地协议测试，不应复制为默认权限策略。普通组件仍只解析明确授予的requires，不能借用调用者私有目录或全产品批准

## 未知状态的迁移合同

状态所有者与可替换门面分离。状态组件同时导出自己的业务接口与`composition.authority_<name>/v1`；宿主`Authority::contract(name)`提供标准迁移契约

1. 工厂只创建候选门面，不能在激活时提前处理业务
2. 从`ctx:capability('authority:<name>')`取得本次迁移专属连续性能力
3. 旧权威quiesce/drain后导出`AuthorityState`，其中snapshot是领域数据，services和continuity为受管Object
4. 候选validate_state先检查领域版本、任务队列或其他业务约束，再通过连续性能力验证主体、revision、服务集合及Object来源/指纹；宿主new_typed同时校验snapshot结构与continuity签发者/契约
5. import_state确认冻结状态；整批发现切换后resume。正常提交前失败等待旧权威abort完成；取消仍由受管回收负责

宿主从旧提供者真实导出反查迁移协议。候选只声明业务接口、故意省略authority sidecar，会在迁移前拒绝；不能通过改名字绕过旧状态合同。领域协议和snapshot可由扩展自行定义，不需要宿主认识队列字段

连续性示例位于`app/tests/fixtures/openness_facade.lua`：输入含authority、services、version、fail_import。它保留稳定服务对象，校验领域版本；测试使用未知`plugin.scheduler_state/v1`并检查队列、计数、失败保旧和旧epoch拒绝。生产清单应把输入描述为明确的 Shape；Dynamic 只用于测试的故障注入

## 生命周期边界

`full_product`不保证任意现有服务都已设计为可热替换的状态权威。改变一个注入依赖会触发core对依赖组件的正常退役/重激活

`CoordinatorAssembly`硬依赖稳定`agent.journal_storage/v2`，文件、独占锁及最后成功序号归该权威；正常检查点通过短Scope发现可替换的`agent.journal/v2`策略。替换必须同时提供`composition.authority_journal/v1`，校验`journal-v2026`领域版本并转交导入的原服务，不能重建原文件或重放Run。在途append先排空，冻结期间后续检查点等待当前策略；append已经开始就不重试写入。失败导入同步恢复旧策略，Actor与storage保持原代次。根退役时沿Coordinator清理上下文直接向稳定storage确认最后落盘，随后释放独占锁

已签发对象和回调保留原主体授权链。撤销后旧对象立即拒绝，即使转交其他调用者也不能恢复。撤销不等于销毁状态，资源回收仍须完成；Faulted不得强制卸载代码

Coordinator/Desktop替换门面撤权后，可信宿主重新绑定原生控制入口，复用同一个Actor、Session、Run和桌面草稿。远端撤权在下一次snapshot/inspect/dispatch调用同步发现并恢复；恢复不重新执行任务或模型请求

## 本地验证

在仓库根目录运行，工作树共享构建产物时显式指定主仓target：

```sh
cargo test -p magumu --test openness -- --nocapture
cargo test -p magumu --test openness_concurrency -- --nocapture
```

较长本地观察可设置`MAGUMU_OPENNESS_MAINTENANCE_ROUNDS=10000`与`MAGUMU_OPENNESS_SEARCH_ROUNDS=6000`：每个维护进程执行一万轮，四个检索主体各执行六千轮；父测试超时或断言失败仍回收两个子进程

第一套测试固定测试宿主后才构建外部Lua/native，校验真实生产契约调用、未知状态迁移、原生文件提交和撤权；另以append/import双门控验证运行中Journal切换、冻结期间排队、失败恢复、严格递增序号和无重复落盘。第二套由父测试实际启动两个维护子进程，同时保持Coordinator的四个真实agent/Run与四个受管检索主体；检索完成后取消一个Run、正常完成其余三个，校验无重放、租约争用、实时撤权、检索延迟分布与清理

测试仅使用临时目录及本地模型，不访问用户数据库或付费接口。日志中的scopes/endpoints/code_owners统计分别来自关闭前core空树、执行器端点和代码owner；原生测试另断言live_instances归零。有限轮次观察不代表无限时长稳定性保证
