# Rust 组合内核

`packages/core/` 是 Rust 2024 工作区成员，包名 `core`，库名 `composition_core`。使用 Tokio 执行可信进程内组件。共享依赖版本、锁文件和构建目录位于工作区根目录

## 语义契约

依据论文 [A Programming Paradigm for Spatiotemporal Composability，v1（2026）](https://arxiv.org/pdf/2608.25512v1) 第 3–5 节

- 插入后 `ComponentSpec` 不可变；`inject` 与 `provide` 定义组件接口
- 注册表、服务预留和生命周期状态只有运行时协调器一个写者；用户 future 不在协调器上执行
- `Runtime::new_local` 将该 Runtime 的协调器和内核任务绑定到创建它的 LocalSet。
  注册表与生命周期仍由该协调器单写；这条约束只界定内核归属。
  compat 的 Send 代理可把工厂发送到其他 WorkerDomain，真实 !Send 对象、
  future 与逆操作在各自 LocalSet 内构造、执行和释放；core 仍统一记账
- `Key::unique` 在静态诊断标签下分配不透明动态身份；运行时接口名称归兼容注册表所有，不得泄漏为静态字符串
- `Context::pin_installed` 在命令回复中返回 CallLease，执行期间钉住导出函数所属实例；丢弃租约或未读取的回复均排队执行 Unpin。不得改成可能在取消时泄漏计数的普通确认
- O-Insert 为未激活及失败实例保留服务槽位；唯一性按带类型键和域判断
- Runtime::cutover为隔离realm已激活候选提供原子发现批次；
  提交校验发现revision、每个旧/新BindingId代次及owner完整导出集合。
  任何校验失败均不退役旧实例，也不调用旧工厂。
  发现别名解析使用提供者自身View的原服务绑定，调用仍经core记账。
  成功后旧提供者单调退役，外部初始化副作用不宣称可回滚；清理Faulted仍保留
- View::stage_publication为候选附属注册提供共享发布屏障；派生View继承，成功cutover在更新全部服务槽后打开。Publication.replaces只覆盖本批冻结旧BindingId，不授予服务能力。失败批次保持屏障关闭；共享状态初始化副作用单独标记，不能称为回滚
- Publication::stage_local为可信LocalSet附属状态登记只读校验与无失败同步导入。
  cutover先复核require_live_owner登记的每个资源创建者epoch/Active/依赖，
  不限于导出服务owner；全部参与者通过后才导入并打开发布屏障。
   回调不得await、调用用户代码或在apply阶段返回失败。
   check发生panic时返回TaskPanicked并保留旧发现；apply发生panic时记录
   PublicationFault，参与者及相关owner保持Faulted，Driver继续承担在途工作
   和真实逆操作的收尾。故障可由Publication.fault及Runtime.status读取。
  PublicationResource标识唯一状态权威，同一资源的修改必须合并进一个参与者；
  同批重复资源明确拒绝。跨线程发布须在目标LocalSet安装PublicationDomain；
  单批本地状态归同一发布域，完整cutover同步段在登记线程执行，随后协调器
  取回所有权继续调度。默认本地运行及未登记域的跨线程拒绝语义保留。
  统一 core 服务槽的 cutover 可连接不同执行域的代理，stage_local 附属状态
  始终在注册线程提交。Send的View只保存身份，!Send状态留在注册线程；
  失败候选在注册线程释放最后发布身份时回收本地参与者，
  跨线程最后释放由下一次注册清扫失效Weak
- Runtime::providers在单个命令内观察多个槽，避免逐项查询跨越cutover。discovery_revision描述注册/退役发现变化，候选就绪后取得提交revision，并同时复核准备前冻结的旧提供者epoch；临时Scope同样会推进revision，冲突须重新准备/提交，不能忽略
- O-Retire 单调；O-Remove 要求已退役、已清理且无子实例
- L-Begin 固定已提交视图并开启新的激活代次
- L-Iter 在检查下一个边界前记录每个逆操作；L-Finish 仅在目标未变时发布
- L-Divert 等待在途步骤完成，再撤销其成功副作用；不得中止已经接受的资源获取
- L-Leave 立即停止对外发现；L-Unload 等待已提交使用者，再按 LIFO 执行逆操作
- `target` 使用当前 ACTIVE 提供者身份；`committed` 在清理期间钉住旧绑定
- 归属关系是树，依赖关系是另一张图；创建子实例时登记退役，不立即移除
- 父实例再次激活前，按子节点优先顺序回收上一代已退役且清理完毕的子实例，释放旧预留
- 继承声明落实为有效子实例依赖，确保子实例清理期间独立钉住继承能力
- 服务操作必须经 `Context::call`；面向组件的 API 不返回裸服务 Arc
- ServiceKey保留原Key<S>身份供跨语言组件声明依赖，不创建第二个服务槽。Context::call_owned是可信适配器入口，仍走同一Command::Call和实时Metadata合并；闭包接到的Arc只能用于这次受管操作，不作为裸服务返回
- ActivationOwner只能pin代次，不能获得提供者依赖权限。service_owner在协调器中核对已提交绑定；跨语言原生代理以此拒绝错配提供者。retire_child需验证调用者当前代次和父子归属
- BindingId只在所属Runtime内唯一；跨宿主核对代次身份时结合ActivationOwner.belongs_to检查Runtime实例，不通过相同数值ID互认对象
- ActivationOwner.pin_live只接受仍生效的代次，供UI更新和动态注册拒绝退役后的新操作；原pin保留清理期间调用已安装代码的语义。Runtime.provider只返回给定View中Active且未退役的提供者身份，不暴露服务值
- Undo::noop是显式空回执，驱动器不保存它；真实逆操作仍按原LIFO记账。长寿命只读查询不得累积无效回执，子组件回执回收仍单独遵守所有权规则
- Status.required/provided/dependencies保留公开不透明ServiceKey；兼容层通过Interfaces.name_for反向映射动态接口名，不将运行时名称泄漏进静态内存。UI提供者监视只比较真实提供者身份/代次/状态，不因临时查询Scope而自激刷新
- request_retire只提交退役；request_dispose还标记所有权子树。
  驱动器只移除退役、无调用/执行、无绑定/回执/子组件的实例，Faulted必须保留。
  显式remove遵守相同约束；子组件被安全移除时回收父级对应的child retirement回执，
  该逆操作此时已等价于UnknownFiber→Ok
- 调用时合并元数据；派生域映射不可变，实时元数据更新不重载使用者

## 失败契约

- 资源获取返回错误时必须具备失败原子性；已知成功子副作用已由运行时接管
- 启动错误或 panic 回滚已知副作用并保持 Failed；显式修订产生新身份
- 清理错误或 panic 保持 Faulted，保留已提交依赖及更早的回执，阻止不安全的提供者释放
- 失败的 FnOnce 逆操作不自动重试；剩余回执和失败标签必须可观察
- 观察超时或调用者取消不能中止已接受工作；Drop 不做异步清理
- 关闭外层 Tokio 前必须显式 shutdown；清理故障必须保留为错误。
  宿主先停止业务、移除所有权树并关闭 core 与本地 executor，再排空共享
  compute，最后关闭并 join worker；线程退出及 TLS 析构完成后释放最终代码 guard。
  Faulted 与残余回执会阻止后续安全释放，取消观察只结束等待
- 任意逆操作的正确性和交换性属于可信语义义务，无法通过 Rust 类型系统证明
- 对外发送、不可信代码隔离和配置加载不属于本 crate 的保证；原生代码卸载由compat-native在本crate生命周期之上通过代码租约和回执约束

## 实现分布

- `module.rs`、`effect.rs`：组件工厂、副作用迭代器和有所有权的逆操作
- `key.rs`、`id.rs`、`coeffect.rs`：带类型身份、域解析和实时拦截
- `context.rs`：受管操作和子实例创建 API
- `fiber.rs`：实例数据及公开状态、阻塞快照
- `runtime/state.rs`：目标解析、依赖图、访问检查和纯查询
- 目标比较实时借用服务槽与Active/代次身份，只有目标实际变化才重新分配绑定表；与committed的比较不创建临时表。状态快照仅在Unloading分支计算WaitingFor，权限/元数据和在途清理顺序不变
- `runtime/driver.rs`、`runtime/commands.rs`：状态转换调度、命令处理和完成事件
- 发现/状态/服务owner纯查询只观察单写者已推进状态，不重复执行全图pump与通知投影；所有变更命令和完成事件仍先pump再通知。Settle/Shutdown保留排空与等待者确认，查询回复不会抢先产生业务成功
- Runtime::subscribe_discovery合并通知注册/退役、发现修订及提供者生命周期变化；查询与纯调用Scope不会自激。订阅后仍读权威发现，通知不携带能力；无settle/shutdown等待者时驱动器跳过完整状态快照构造
- Runtime::subscribe_lifecycle独立观察全部实例的状态、在途调用与回执变化及关闭，供局部就绪/退役等待；纯查询不自激，也不把临时Scope事件混入UI发现通知。宿主先订阅再读状态，醒来重新核对同一局部树
- 已推进图中的Active、未退役且无错误owner，其Call/Pin/Unpin及调用完成
  只更新该owner的生命周期stamp，不重扫服务图。Loading/Unloading、panic、
  退役、服务槽及所有权变化保留完整固定点；禁止把此局部计数路径扩展到图变化。
  driver_tests按64组有界DAG及调用计数序列与完整固定点逐步比较快照和通知stamp。
  MAGUMU_PERF显式开启有界累计扫描计数，日志只含节点数量。
- `tests/`：确定性并发场景和有界属性测试参考模型
- `examples/example.rs`：监听器移除与提供者替换示例，使用公开 API

## 验证

生产模块入口说明职责和状态权威；公开项用中文说明结果、错误与生命周期边界。
文档门禁使用`RUSTDOCFLAGS='-D missing_docs -D rustdoc::broken_intra_doc_links'`
配合`cargo doc -p core --no-deps`；README示例由crate文档测试编译执行

在仓库根目录运行：

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p core --example example
```

通过 Notify、通道或 Barrier 建立测试顺序。超时只限制观察，不能根据等待时间推断清理完成。早期测试保持内存执行，不引入外部服务。模型等价测试仅在有限、无环、无失败且提供完整的假设下成立

不提交 `target/` 或会话本地 `.pi/` 状态。保持本契约、面向用户的 API 文档和实现一致
# 原生可选依赖

ComponentSpec 的 inject_optional/inject_optional_service 声明可选槽。
缺席冻结为空绑定，提供者出现、撤销或换代沿原清理和排空链重新激活。
同键声明必需优先。目标比较包含空绑定，清理读取旧 committed。
optional_service_owner 在同一协调器步骤校验代次、View 及声明策略；
仅 OptionalDependencyMissing 表示合法缺席，其他错误原样保留。
可选环稳定报告 DependencyCycle；状态区分 required/optional，
dependencies 只记录实际提供者。回归为 tests/optional*.rs。
