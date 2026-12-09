# 原生动态模块

composition_native 通过稳定 C ABI 连接宿主与独立编译的可信 Rust 模块；不依赖双方 Rust ABI 一致

NativeLibrary::downgrade提供WeakNativeLibrary观察句柄；管理清单保存弱引用，
真实代码租约由Session、对象及逆操作持有。最后租约释放即可卸载映像，
查询清单只在观察或排空期间临时upgrade；故障自持有仍保留代码。

- abi.rs：版本2函数表、composition_module_v2入口、临时字节writer及不透明实例；旧v1入口仅用于加载时明确拒绝，不调用
- wire.rs：严格Serde协议，显式字符串标签、值、能力、请求和响应；Bytes只用MessagePack bin
- codec.rs及codec/：MessagePack [2,payload]，固定92 02前缀；先校验长度/深度/节点/UTF-8/有限浮点/重复键及尾随，再构建值树；输出budget在进入子容器/复制blob前检查限制，不能只在递归序列化后检查深度。限制和完整编码见doc/dev/compat-native/WIRE.org
- codec/strict/：原生边界的map-only读取器。
  ProtocolDecode根及嵌套Capability/Contract/Shape/匿名变体载荷都必须显式走map读取，
  防止Serde缓冲枚举内容后恢复位置数组；共享契约Serde定义变化时同步这里的
  原生读取形状和全变体测试。合法arguments/List/Tuple仍为array
- sdk.rs：模块端单线程future轮询、独立请求恢复、Host能力调用和一次性逆操作回执
- sdk/reactor.rs：export_async_module为需要Tokio I/O的模块提供库内专属线程、
  current-thread reactor和LocalSet。拥有型ABI字节队列连接隔离宿主worker，
  Module/Host/Rc/future不迁移；destroy关闭队列并join模块线程及TLS，
  之后宿主才能物理卸载。不创建第二Application或组合Runtime。
  独立库的Tokio TLS不能借用宿主LocalSet；普通export_module仍保留。
  tests/async_io.rs固定宿主后晚编译真实DLL，八轮覆盖进程、回环TCP、
  计时器、回调、业务错误回执、撤权、取消排空及Linux映射卸载
- sdk/targets.rs：本地目标租约、导出批次与安全点回收。
  编码全体递归值和全部参数期间只保留本地租约，不逐元素提交Export；
  排队调用取消或部分编码失败直接丢弃批次。批次经Host通道转交Module，
  sdk/entry.rs完成整条Response的二进制编码后才提交导出并调用writer。
  整帧编码失败不提交导出，但已登记业务undo仍保留，ABI故障仍须钉住实例。
  sdk/entry.rs同时提供ABI工厂宏；sdk::step和export_module公开路径不变
- portable.rs：自动导出宏生成的数据方法到SDK的适配，拒绝直接搬运GuestContext/LocalUndo
- typed.rs：NativeValue、Callback/RemoteObject及Published对象/回调、EffectValue；native_interface生成NativeExport，Host作为受控能力注入
- shared/：正式portable接口的完整Value/Wire适配，from_shared不筛除方法，
  from_component只构造ComponentModule/v1根。CallContext按实例domain检查能力，
  自调用和宿主调用都通过受管$invoke_shared转交真实caller，回执仍归core。
  常见Error用版本化二进制错误信封保留分类，低层原生文本错误保持NativeRemote。
  同一中立CallContext内的Host请求用futures异步Mutex非阻塞排队；
  不使用会在poll时登记模块TLS的Tokio同步原语，避免钉住宿主线程上的映像。
  低层Host仍是单待恢复槽，不能把busy限制泄漏给并发中立客户端。
  模块本地能力持有独立租约；未导出且本地引用归零的guest目标在下一次
  step安全点回收，不等待实例销毁。宿主导出引用与本地租约分别追踪，
  Release只撤销对应导出，不能销毁仍被模块本地能力持有的目标。
  factory的create/describe/prepare不执行业务initialize；子图由host装配。
  tests/shared.rs直接引用dual-components正式业务crate，
  fixtures/shared_component.rs只保留旧测试角色名的显式别名。
  固定宿主后晚编译引用同一业务crate的薄模块，同时验收内置和FFI，
  失败清理在子进程中保留Faulted代码，退出后才删除测试映像
- loader/mod.rs：可信库加载、版本检查、实例/代码租约、宿主回调调度与回执执行
- 冻结映像的复制/摘要阶段只输出字节数和耗时，不输出路径或代码。
  根 dev/test profile 定向优化 sha2 压缩及采样命中的校验/调度内核，
  摘要仍覆盖整个私有映像，
  核对成功后才允许dlopen；debug符号关闭，日常增量编译沿用根profile。
- loader/worker.rs：open_isolated为每模块建立专属执行线程，load/probe/create/step/Release/destroy均在该线程；宿主只交换拥有型ABI封包，能力表、caller、owner pins和undo仍在原LocalSet。HostCall回复后可推进其他请求，支持同实例重入
- loader/codec.rs：动态Value/Wire转换，能力只解析已委托的实例内ID
- loader/shared_calls.rs：activate及普通方法参数、宿主返回能力都在传递时
  向真实caller登记释放回执，业务及嵌套回执清理完成后才移除本次授予的ID。
  同实例父子依赖不会在宿主表形成永久Session环；故障清理仍保留能力与代码。
  普通方法的能力不按请求结束批量撤销。登记闭包持有本批ID的待接收守卫；
  endpoint创建失败、实时撤权或core未执行时，最后闭包引用释放即回滚本批。
  core接受后闭包随运行时工作保留，取消观察不抢先删除；实际执行登记时
  守卫交给undo，只有caller清理才能释放。Faulted不回滚，不重写原授权链。
  对象调用装配闭包只克隆并转交具名invoke_object实现
- examples/host.rs：固定宿主；examples/module为独立构建模块及Lua客户端

语言VM可以用Host.forget_guest撤销本实例生成的派生对象，target0不得移除。模块销毁显式clear calls/undos/objects以打断闭包捕获Host形成的本地Rc环；不能用此路径掩盖failed inverse，Faulted Session仍保留代码

无参控制消息使用空结构体变体，不使用 unit 变体，确保Serde的deny_unknown_fields生效；
Capability.contract和Complete.receipt必须显式存在，不能让Option缺字段静默变成None。
预扫描须拒绝整数枚举tag，Serde默认identifier会按声明顺序接受整数，不能只依赖rename。
输入容器在分配键集合前检查剩余节点的最小需求，输出budget逐节点计数且不计map键，
超限头部不能进入子项序列化

所有语言/模块实例从创建起保持在所属线程，不为解释器或Rc添加unsafe Send。open/open_versioned保留调用方线程的同步入口，生产app使用open_isolated/object_async。同步C步骤隔离后宿主timer及撤权可运行；取消只撤销观察，已接受执行和清理须排空，不能强杀线程或提前卸载

动态库静态链接的Rust std有独立TLS析构表，跨库析构次序没有保证。专属回收线程join执行线程后才释放Send的OS Library句柄并删除冻结映像；VM、Rc及模块实例始终留在执行线程。可信模块卸载钩子须支持该回收线程。ABI故障、未接收回执及失败undo仍钉住实例和代码；drain只确认已提交队列排空，不把Faulted清零

NativeLibrary::finish_retired等待当前宿主线程已释放最后租约的隔离模块，
确认执行线程join、模块TLS析构及映像回收全部完成。进程退出前须先关闭core
作用域、释放Application和LocalSet所有权根，再await此入口。等待future
固定在宿主线程，并发观察者串行等待；取消后完成收据仍归宿主队列。
仍被活对象或Faulted钉住的模块继续保留代码租约。

输入字节仅在step中借用，writer恰好一次立即复制完整输出；
无输出/重复/超长/空指针均为协议故障，不静默截断。
内存由分配方释放；不跨ABI传Rust容器、Future、trait object、TypeId。
create无外部副作用，destroy不得跨ABI panic；
export_module捕获unwind但不能防止abort或内存破坏

Root对象、派生对象、在途请求和逆操作持有Session/库租约。
GuestLease按模块target去重，最后宿主引用释放后发送Release；模块target
描述不能中途变更。模块本地租约独立于宿主导出引用，Release后本地调用仍有效。
Host能力表属于模块实例；显式release、真实caller作用域清理或实例销毁释放
委托，不在单次请求结束时清空跨请求能力。不能把数字ID当成跨实例授权。
根对象target=0保留到Session销毁；Faulted清理必须钉住能力和代码

结果解码和输出契约错误必须保留模块回执。逆操作失败、ABI故障或损坏响应必须保留Session和代码，try_close不能越过残留实例。不得把故障钉住当成正常资源泄漏而强制清空；实际无法安全自动恢复时保留到进程退出

Module::from_export使用portable_contract，只公布无宿主Context且不返回TypedEffect的数据方法；完整方法优先用native_interface，也可使用低层SDK。不得把仅支持数据的适配描述成可跨ABI传任意Rust引用

完整类型化模块使用native_interface及Module::from_native，支持Host注入、Callback、
PublishedObject/PublishedCallback及EffectValue；不需要手动分派。
SDK与宏都不得在数据转换失败时丢弃EffectValue中的逆操作。
接收的Host能力在release前可跨多次调用保留，返回的Guest能力以共享GuestLease保持代码，
禁止提前Release或把同一target换成其他契约

测试必须先固定宿主，再单独编译未知模块，并比较宿主hash；应包含正常卸载、旧代次、逆操作失败、Lua重入和ABI panic。运行cargo test -p composition_native及工作区Clippy。Linux为已验收平台，其他平台不宣称已实测

codec/properties.rs使用Proptest生成有界递归Wire、Contract/Shape和协议消息，
直接比较原值与解码值的逐类型语义，有限Float按位比较以保留正负零。
随机字节只验证不panic；超限头部无载荷测试验证具体Limit先于载荷读取，
不宣称测量堆分配预算。独立golden与固定安全回归不能被属性测试替代

tests/dynamic/fixture.rs让唯一包名复用根target中的依赖缓存，
只回收本次包的库、depfile、deps和fingerprint，不清理共享依赖。
动态场景在固定宿主子进程执行，版本化映像使用fixture私有TMPDIR；
正常租约释放时删除映像，Faulted映像保留至子进程退出，再由父进程TempDir回收。
不得在子进程退出前删除仍加载的故障映像，也不得清理其他测试的产物
