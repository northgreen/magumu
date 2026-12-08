# 跨语言自动导出宏

过程宏包 composition_compat_macros，只依赖 syn/quote，不依赖语言解释器或运行时；由 composition_compat 重新导出

## 模块导航

- `src/lib.rs`：仅保留五个过程宏的语法入口与统一错误输出
- `src/value_identity.rs`：稳定 DTO 身份解析与属性拒绝规则
- `src/value/`：`mod.rs` 装配派生；`fields.rs` 共享字段模型和描述/解码片段；`record.rs` 与 `enumeration.rs` 分别生成记录和分支转换。递归描述先占位再展开，不经 JSON
- `src/interface/`：`parse.rs`校验身份、方法名和receiver；
  `method.rs`提取返回值、wire参数及caller注入；`contract.rs`生成有限根身份与完整描述；
  `dispatch.rs`保留Result错误和TypedEffect回执；`client.rs`生成指纹校验和调用方法；
  `mod.rs`只遍历方法并装配片段
- `src/signature_tests.rs`：独立手写客户端和泛型DTO签名基线；
  诊断正反例在`interface_tests.rs`、`value_tests.rs`，
  真实回执与caller/owner验证在`packages/compat/tests/interface_effect.rs`、`interface_identity.rs`

assembly.rs的derive(Component)由composition_host重导出，
生成ComponentAssembly和同名Inputs；字段必须显式inject/input，只允许具体具名结构体。
assembly/options.rs先校验完整属性组合，assembly/fields.rs生成同一字段模型；
本地和portable生成具名激活方法，保留Self关联生命周期函数的解析上下文，
工厂闭包只克隆并转交冻结输入及依赖元组，不在闭包内重新解析身份。
inject(identity=inputs.foo())在prepare求值一次，
声明和每次激活resolve共用同一Dependency；生成局部变量使用字段序号，
避免前导下划线/同名组合冲突。inputs要求Clone+'static，不要求Send/Serialize；
初始化和同步/异步多接口导出只调用具名函数，不藏业务控制流。
未知/重复选项、未分类字段与不完整多接口选项必须报错；assembly_tests.rs保留拒绝案例

quote!内部同样按普通Rust代码分行，重复字段Shape和参数解码生成使用具名片段，不以整行TokenStream隐藏分支和错误路径。调整排版不改变生成的公开契约、字段顺序、方法注入、回执或类型化客户端校验；需通过全工作区宏使用者与动态加载测试

native.rs中的native_interface生成composition_native::typed::NativeExport，使用NativeValue转换普通数据/能力，Host 参数由注入提供，不使用外部反序列化，EffectValue保持回执。该宏同样不包含业务语言绑定

component_interface的portable选项生成完整PortableExport与同语义Client，
签名使用CallContext/CallEffect/ServiceRef/Callback；宿主私有类型编译拒绝，
不筛方法。可卸载代码不使用Contract/descriptor/fingerprint静态堆缓存。
参数与输出生成PortableValue约束，Rust解析别名后递归检查容器；
DTO显式派生PortableValue逐字段/枚举分支建立证明，普通ComponentValue
仍可使用本地Endpoint/ObjectRef。portable_value.rs只生成类型证明，
不改变wire身份或值转换。不能只依赖token黑名单判断跨部署签名。
interface/shared.rs负责桥及客户端，旧本地接口生成保持原行为。
中立客户端new_at复用ExportObject::contract_descriptor_at的完整受检描述，
避免每次contract_at+fingerprint重复构造及验证类型图。
portable接口沿用其无静态堆缓存的默认实现，
宿主固定接口及动态身份仍遵守已有缓存预算
export_owned生成具名dispatch_owned桥，保留caller、代码owner及执行器，
错误到CallEffect和本地undo的转换不放在对象工厂捕获闭包内。
Component的portable选项在同一字段模型上转交portable_assembly.rs，
state只在激活构造，input_name固定Inputs名义身份；输入Shape和依赖同源。
inject解析结果使用按字段序号生成的独立绑定，构造时显式映射原字段，
不得让业务字段名遮蔽inputs/context/dependencies/provided等控制变量。
initialize返回Result<CallEffect<Self>>，同步exports只发布具名处理器，
children表达式产生宿主管理的PreparedComponent子图，不在模块开Runtime

`ComponentValue`为结构体、元组结构体、枚举和具体泛型实例生成语言无关类型描述与值转换。
默认名义类型名称来自完整Rust类型名；具体DTO可声明
`#[component_value(name="demo.request",version=1)]`固定wire身份demo.request/v1，
不依赖Rust模块路径。名称为非空ASCII字母/数字/._-，版本为无后缀非零u32；
显式身份不接受泛型声明，拒绝重复属性/选项、未知选项和嵌套字段/分支属性。
解析在value_identity.rs，诊断在value_tests.rs并有compile_fail文档测试。
递归描述先占位再递归填充，字段集合和分支转换严格校验。
不得通过serde_json转换业务Value，否则会丢失对象、函数句柄或整数精度

`component_interface(namespace,name,version)`为具体固有impl中的公开&self方法
生成Contract、分派和同名Client。异步方法等待时不持有RefCell借用。
方法返回Result<T>或Result<TypedEffect<T>>；后者erase时即使输出转换失败也保留undo。
生成代码只使用composition_compat的公开API，不生成目标语言特定绑定

不支持的union、泛型方法、可变/消费self等应产生编译错误，不能默默跳过可见方法。私有方法不进入公开契约。类型化Client构造时比较完整契约指纹

GuestContext参数由调用器注入，不出现在契约参数和类型化Client方法中。
portable_contract/dispatch_portable只按无GuestContext及非TypedEffect筛选，
不按能力Shape过滤；原生from_export调用者须保证参数和结果为纯数据，
不能跨ABI搬运本地逆操作

component_method(name="wire-name")只映射公开wire名称，宏展开时移除此辅助属性；
重复名称、非法字符和零版本必须拒绝。
ExportObject::contract_at/生成Client::new_at显式绑定运行时根接口身份，方法Shape不变；
export_owned固定原代码owner，业务资源仍按传入GuestContext记账。
Value的ComponentValue仅对应明确Dynamic接口，已知对象优先ObjectRef，不以Dynamic绕过指纹检查

生成interface_id只返回根接口身份，ObjectRef<T>构造Shape用它，
不递归调用整个T::contract；窗口split等自引用对象必须有限展开。
生成Client::in_context只更换调用记账上下文，不能重新解析/替换对象或赋予目录能力；
wire名不得与该生成辅助方法冲突。独立测试必须使用真正不同的caller身份，
并对照旧手写契约，不能用生成契约对比自身

生成公开客户端和Inputs有中文文档；客户端方法和Inputs字段保留原doc属性，
并补充受管调用或宿主输入的边界说明。
只传递doc属性，不能把wire辅助属性或其他业务属性复制到生成方法。
公开文档用`RUSTDOCFLAGS='-D missing_docs -D rustdoc::broken_intra_doc_links'`
配合四基础crate的`cargo doc --no-deps`验收，签名基线仍逐项核对原公开方法

宏运行行为测试见packages/compat/tests/macros.rs，真实Lua对象互操作测试见packages/compat-lua/tests/lifecycle.rs。动态库ABI在compat-native，固定宿主加载验收见其tests/dynamic.rs；自动分派生成不能单独当作动态加载验收证据
