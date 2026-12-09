# 语言兼容层

Interfaces.restricted复用明确授予接口的原服务槽，保留类型描述发现但不授予其他服务解析；with_interfaces保留调用方core身份和资源记账，只替换解析目录。脚本函数/回调沿用代码所有者目录，不能借调用方私有目录扩大能力

GuestContext::invoke在进入core.effect前同时检查caller目录与Endpoint原授权链，
保留已撤销回调的Error::CapabilityRevoked；Endpoint::call仍在实际分发前复核。
不能把权限检查移到跨语言回调正文，也不能以字符串ActivationFailed冒充明确撤权类型。
受内核监管的cleanup保持既有清理豁免，撤权不能切断逆操作责任

包名 `composition_compat`，不依赖解释器

- `interface.rs`：语言无关的 Definition/Backend/Loader、版本化接口身份、受管 GuestContext 和内核代理激活
- `executor.rs`：LocalSet 分发器、本地可调用对象与逆操作所有权；真实语言对象保持 !Send，只有句柄和结果跨越内核命令边界
- `value.rs`：有所有权的跨语言值与可调用能力
- `value/map.rs`：Map与Record的ValueMap使用排序连续字段，仅占实际值槽位；
  数组/迭代器collect与BTreeMap双向From保持排序及最后写入语义，
  支持insert/remove/get/索引/借用和拥有型迭代。
  ABI封包仍采用原有严格Wire映射，重复字段仍在解码边界拒绝。
  Object内部共享不可变描述与原owner/origin，克隆不改变授权或租约检查
- `contract.rs`：可发现契约、版本身份、规范指纹和严格值校验

值校验成功路径只借用地址段，错误时再生成完整InvalidValue.path；字段集合、名义身份和深度预算保持严格。生成接口通过ExportObject::contract_fingerprint复用固定身份的成功指纹，不缓存对象/owner/权限；new_at的不同运行时身份仍计算完整契约指纹，不能复用默认身份结果
ContractDescriptor构造时完整校验并冻结类型图及规范指纹，
调用只省略不可变描述的重复验证，实际值仍逐字段检查。
Record先完整核对有序键集合，再同位配对Shape/Value，避免重复字段二分查找。
MAGUMU_PERF显式启用按方法有界聚合耗时/遍历计数；外部实际值仍完整递归检查，
校验失败的Effect.undo、owner、caller及代码租约边界保持原样。
ServiceObject沿用本地Object的同一冻结Descriptor，传输能力在恢复边界
构造受检Descriptor；中立客户端比较完整冻结指纹，克隆共享类型图。
中立调用同样复用Descriptor检查实际值，权限与owner租约仍逐调用实时校验
生成接口复用固定DTO描述；动态身份各自生成完整描述，最多缓存64项。
描述缓存不含Object、owner、caller、目录或CallLease；
可变Contract的公开check方法仍每次验证描述
Object受管分派在输入校验后和处理器成功返回后消耗调用链共享额度，
每64个检查点交还LocalSet调度权；嵌套spawn继承额度，等待时间保持额度。
独立根调用另建额度，经原core命令、执行任务与回复路径推进。
代码租约及Effect.undo沿原顺序保留，值校验完整执行。
验证入口为executor_chain_tests及executor_cooperative_tests，覆盖嵌套公平性与逆操作回收
portable_contract不使用静态堆缓存：可卸载模块中的Rust静态值没有自动卸载析构，避免描述图跨每次映像加载遗留。宿主本地固定接口的描述缓存与此边界区分
PreparedExport由代码owner持有冻结描述，publish_prepared复用描述并逐次创建端点；
token只证明类型与描述匹配，实时授权、caller、owner及undo继续沿原调用检查。
LocalBackend使用Object::export_descriptor；其他后端默认沿原publish流程。
动态publish_at继续核对完整方法及DTO指纹。验证入口为portable::prepared::tests。
- `object.rs`：自描述对象与所属代次租约，输入先校验、输出失败保留逆操作
- `convert.rs`：ComponentValue、ExportObject、类型化ObjectRef与TypedEffect；宏实现位于compat-macros
- `portable_value.rs`：PortableValue及容器传递证明，DTO用同名派生逐字段
  检查；Callback/ServiceRef支持双部署，Endpoint/ObjectRef只保留本地转换。
  Value保持显式Dynamic协议，不承诺把传输能力转换成本地专用句柄。
- `portable/`：显式双部署的CallContext、CallEffect、ServiceRef/Callback和完整
  ComponentModule/ComponentFactory v1。内部直接Value；Transport分支只在模块内部
  表示实例能力，宿主ABI解码必须恢复Object/Endpoint，数据输入及Lua/缓存拒绝裸标识。
  业务能力接口必须完整生成，不能用portable_contract的纯数据子集冒充。
  客户端只换实际caller，派生代码仍归原owner；无隐藏Runtime或全目录解析。
  用法见doc/dev/compat/PORTABLE.org，同源运行验收见packages/compat-native/tests/shared.rs
- `data.rs`：公开Data受限动态数据树及Bytes字段包装；逐分支直接转Value，Data拒绝所有能力/名义值、非有限浮点及超过64层嵌套。from_json/into_json仅为显式外部JSON边界，Bytes转JSON报错，不作隐式编码
  显式JSON边缘可用`json_into_value/json_from_value`直接构造目标树，
  保持排序、数值种类及原错误次序；字节错误等待全树数据检查完成后返回。
- `path.rs`：原平台路径的无损值与转换，保留 `agent.path/v1` 名义身份；Unix 字节及 Windows UTF-16 分别传递，外平台表示明确拒绝。文件访问与授权由消费侧拥有；属性测试见 `tests/path_wire.rs`
- `containers.rs`：标准集合/定长数组/共享数据指针及平台整数转换；HashMap固定排序，Set拒绝重复，usize/isize以u64/i64描述并检查本机范围，Rc/Arc不保留跨语言指针身份
- `kernel.rs`：通用Object形式的上下文、View、受管子组件、任务和流，保持语言无关
- `language.rs`：开放Backend的describe/prepare与编译工厂instantiate契约、严格能力/执行限制及业务代次包装；language生成的对象/回调绑定业务owner，不能以运行时owner寿命延长业务调用权限
- `language/types.rs`：语言v2稳定DTO；Description以Capability集合及OptionsSchema
  声明能力，Prepare.options是Data且要求Map根节点，Instantiate.kernel显式委托内核、
  inputs独立传实例值或明确能力。Limits的Serde仅用于外部配置，
  不用于Backend组件传输；旧Backend需重编译
- `assembly.rs`：AssemblyDefinition/AssemblyFactory/AssemblyInstance结构化协议；
  输入Shape和名义types、requires/provides完整Contract、每节点backend_options及子图
  分别声明。验证限制16层/256节点并拒绝重复提供者，不执行工厂或把inputs塞入语言选项。
  Rust宿主资源输入仍保持独立类型，跨ABI不能传Rc
  assembly/input_json.rs是配置边界的纯值编码，公开路径仍为
  assembly::input_json：普通JSON保持Data语义，名义值使用严格
  $composition_input/version=1封装；拒绝重复字段、未知版本、越界和任意能力。
  编码保留Record/Variant身份、Signed/Unsigned区别及Bytes，不改变输入契约校验

Object.owner是当前调用保护的所属代次，origin是最初签发对象的owner。
language::bind_value的普通对象/回调调用先pin_live，旧树异步清理期间也立即拒绝
新请求；内核cleanup仍用旧installed代码，不能让发现切换打断已登记逆操作。
language::bind_value增加业务保护时必须保留origin，
不能把宿主授予的真实对象变成身份不明的假代理；相同契约的自建对象仍有自己的origin。
核对能力签发者用Object.originates_from(Runtime, BindingId)，同时检查Runtime实例；
BindingId 数值不是全局唯一标识或权限令牌。
新注册可用pin_live_owner拒绝退役代理；这些API均不授予目录解析或全局Runtime控制权限
- `resources.rs`：本地 TaskHandle 和有界 StreamHandle、合作式取消、关闭优先级
- `tests/local.rs`：非 Send 资源获取、等待者取消、精确线程归属和动态接口身份回归

## 固定执行域与准入

`WorkerPool::start(WorkerSettings)` 创建固定数量的 OS 线程，每个线程拥有
独立的 current-thread Tokio、LocalSet 和 LocalExecutor。WorkerDomain 仅暴露
诊断身份与 dispatcher；线程数量独立于 Agent 或组件数量。

1. 通过 `GuestContext::execute` 发送 Send 工厂，在目标域内构造 !Send future
   和真实对象；原 caller、owner、权限链和 core 回执归属保持原样。
2. 堆捕获使用 `execute_sized` 显式申报 String、Vec 等拥有型负载；普通 execute
   只计算闭包本体大小。真实语言对象及逆操作始终在所属域释放。
3. 每域 admission 同时限制排队项、负载字节与等待者。预算等待发生在 core
   接受操作前，等待返回后复核授权；撤权保留 `Error::CapabilityRevoked`。
   等待者满返回 `Error::Busy`，单次超限返回 `Error::PayloadTooLarge`。
4. 调用链延续由私有令牌随票据传递，外部调用者无法伪造。根入口停止后，
   已受理票据、既有调用链回调和清理仍能推进；这项豁免沿原授权和租约检查。

排队预算在命令取出时归还；它限制入口积压，执行中的异步处理器沿用业务
并发限制。受管调用接受后由 core 保存完整 Effect，观察 future 被丢弃也会
继续登记成功副作用的逆操作。关闭与入口票据受理共享同步线性点。

所有本地操作与逆操作通过 spawn_local 执行，分发器借用在执行前释放。
禁止跨脚本 await 持有 RefCell 借用，也禁止为语言对象伪造 Send。
Runtime 协调器留在创建它的 LocalSet；各 worker 的本地注册表留在各自域。
活对象保持原线程亲和；改变位置须重建或替换组件。

关闭先由宿主停止业务并清理 core 树，再关闭 executor、排空 compute 和关闭
WorkerPool。executor 以 `ResidualEffects` 拒绝残余调用、逆操作或清理故障；
core 的清理故障保持 Faulted。WorkerPool 成功 close 会 join 全部线程，
待 TLS 析构后才释放 keep_alive guard；失败时保留相关线程及 guard。
Drop 仅保全代码映像，显式 close 才能确认回收。
原生/Lua 的既有线程隔离及代码租约规则继续适用。

宿主装配步骤见 [执行域指南](../../doc/dev/compat/PORTABLE.org#固定工作域装配)。

只有内核接管的操作可以直接调用端点。使用 GuestContext::invoke/call 保证取消安全的逆操作登记。资源获取后输出转换失败，必须用保留逆操作的 Effect::failed，不能直接返回 Err 丢失清理责任

服务处理器接收调用者 Context，句柄调用代表显式能力委托。接口名为版本化名义契约；动态名称映射到唯一内核键，不泄漏静态字符串

对象接口通过declare_contract/provide_object/require_object共享一个服务槽。
完整契约指纹用于注册和类型化引用匹配，不能用Rust TypeId跨语言或跨动态库判断身份。
Record/Variant保留名义类型名，字段必须精确匹配；拒绝未知引用、非法位宽和纯别名循环。
对象方法输出校验必须发生在保留Effect.undo的路径上

旧Key<S>通过bind_native/bind_native_with复用原服务槽。
自动导出S的dispatch在LocalDispatcher所属线程执行，M沿用原生Metadata::merge；
Context参数由宿主注入。原生代理每次核对提供者BindingId，拒绝跨域或新提供者错配。
注册更新前检查重复，不能在declare传统名称时覆盖native目录

Kernel只授予受管能力，不暴露全局Runtime管理员权限；子组件retire需校验父代次。任务/流用Object表示，引用不等于无限延长owner激活；逆操作关闭或取消资源，仍按内核规则等待已接受工作。动态契约的Dynamic表示有界动态值，不放弃有限数值/深度检查

ForeignActivation读取continue分支后保存下一Endpoint并返回Step::Continue，不能在单一步骤中循环所有guest阶段。每阶段逆操作仍经Context.invoke记账。原生动态加载在compat-native，验收必须固定宿主hash后才编译模块，不能以预绑定脚本示例替代

导出脚本函数通过 GuestContext::pin_installed 钉住创建自己的激活，独立于调用者生命周期。CallLease 必须随内核回复传递，避免取消泄漏计数；Drop 通过命令释放。拒绝已结束代次的句柄。提供者租约保护在途执行，不保证未来任意外部副作用

运行 `cargo test -p composition_compat` 和工作区 Clippy。先 shutdown 运行时，再 executor.close。close 必须拒绝待执行或失败逆操作，不能仅因丢弃可调用引用就宣称资源已清理

公开文档使用`RUSTDOCFLAGS='-D missing_docs -D rustdoc::broken_intra_doc_links'`
及`cargo doc -p composition_compat --no-deps`验证；README的完整Rust例子纳入文档测试。
COMPONENTS中的摘录明确标记text并链接可执行example，不用ignore隐藏未定义上下文

用户双部署指南位于`../../doc/dev/compat/PORTABLE.org`；Rustdoc类型示例位于`src/portable_examples.rs`，普通示例和compile_fail继续参与`cargo test --doc`。
# 原生可选合同

Requirement<T> 统一声明目标与 Presence，重复身份保留首次槽位且必需优先。
Definition 为 v3，AssemblyDefinition/AssemblyInstance 为 v2，
ComponentFactory/ComponentModule 为 v2，Kernel 上下文对象族为 v3。
宏的 Option<Client> 使用 Dependency::resolve_optional；缺席只读取
本代次已提交结果，撤权、策略、过期和指纹错误继续返回。
portable 依赖为 Vec<Option<ServiceObject>>，缺席保留原槽位，
必需空槽及错误指纹拒绝。C ABI 通用函数表保持 v2。
