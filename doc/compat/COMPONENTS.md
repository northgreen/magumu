# 声明、组装和使用组件

组件有两份明确的声明：

- `#[component_interface]` 写在方法实现上，描述对外接口，生成契约、分派和客户端
- `#[derive(Component)]` 写在组件结构体上，描述依赖与宿主输入，生成装配过程

实际安装仍由 `Application` 发起，生命周期由 core 管理。宏不会创建第二套容器或运行时

下文代码块是从完整例子中摘出的声明或调用片段，依赖例子中的类型与上下文，
不作为独立编译单元；完整可执行版本以下面的example命令为准

完整可运行例子：

```sh
cargo run -p example --bin components
```

源码：[example/src/bin/components.rs](../../example/src/bin/components.rs)

## 1. 声明组件与接口

```text
use composition_compat::{component_interface, GuestContext, Result};
use composition_host::Component;

#[derive(Component)]
struct Greeter {
    #[inject]
    echo: EchoClient,

    #[input]
    prefix: String,
}

#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    pub async fn greet(&self, caller: GuestContext, name: String) -> Result<String> {
        self.echo
            .in_context(caller)
            .echo(format!("{}，{name}", self.prefix))
            .await
    }
}
```

`echo` 只声明一次，宏会从 `EchoClient` 取得接口身份，生成 core 依赖列表，并在每次激活时取得和验证服务，再填入该字段。不再手写 `vec!["demo.echo/v1"]`、`require_object` 和 `EchoClient::new`

`prefix` 是宿主输入，不是服务依赖。它会进入生成的 `GreeterInputs`，不会被当成可从目录查找的服务

每个字段必须明确标记 `inject` 或 `input`。没有标记、重复标记或未知选项会报错，不根据字段类型偷偷猜测权限

## 2. 组装

```text
application.install::<Greeter>(GreeterInputs {
    prefix: "你好".into(),
}).await?;
```

这次调用依次完成：

1. 根据输入固定接口身份与依赖绑定，校验契约及冲突
2. 将装配定义挂到应用根，由 core 解析依赖
3. 激活时解析已声明依赖、创建实现、运行具名初始化
4. 导出对象并发布服务

返回 `InstalledComponent`，含组件 ID 和提供的接口列表，可显式 `retire().await`。单接口可以 `into_service()` 转为原有 `Service` 管理门面，不重复安装

安装到指定生命周期下：

```text
application.install_in::<Greeter>(&parent, inputs).await?;
```

子组件随父作用域退役；依赖的服务不因此成为它的子组件。跨 Runtime 的父作用域会被拒绝

## 3. 输入不是用户配置格式

`GreeterInputs` 是宿主构造参数，需要 `Clone + 'static`，不要求 `Send`、`Serialize` 或 `Default`

输入可以是经过严格解析的配置，也可以是 `Rc`、共享状态、通道等可信宿主资源。`Clone` 的含义由类型决定：克隆 `Rc` 共享权威状态，不等于复制数据库、任务历史或权限

每次激活重新构造组件。需要新建的状态放在具名初始化或导出函数中，不把上次激活的服务对象当输入复用

## 4. 动态接口身份

依赖使用配置选择的运行时接口：

```text
#[inject(identity = inputs.settings.model_identity())]
model: ModelServiceClient,
```

表达式在 `prepare` 时只执行一次。声明依赖和激活解析使用同一个 `Dependency<ModelServiceClient>`，重激活不会重新求值配置或重新猜服务名

默认单接口的提供身份也可以指定：

```text
#[component(identity = inputs.settings.service_identity())]
```

身份变化需要重新装配。方法的参数 Shape、wire 名称、版本校验和指纹验证不会被放宽

## 5. 具名初始化

```text
#[derive(Component)]
#[component(initialize = initialize_greeter)]
struct Greeter {
    #[inject]
    echo: EchoClient,
}

async fn initialize_greeter(
    instance: Greeter,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Greeter> {
    // 在此登记受管订阅或清理责任
    Ok(instance)
}
```

初始化在依赖解析后、服务发布前执行。部分失败时，已登记的回执仍归 core 清理；清理失败保留 Faulted，不靠丢弃对象伪造成功

初始化不应发送一次性模型请求或执行工具。依赖替换可能重新激活组件，任务必须继续使用协调器的一次性执行许可

## 6. 多接口共享状态与异步装配

Desktop 等单一状态权威可声明一组提供项：

```text
#[derive(Component)]
#[component(
    contracts = desktop_contracts(),
    exports = export_desktop
)]
struct DesktopAssembly {
    #[input]
    state: Rc<RefCell<Ui>>,
}
```

`exports` 是具名函数：接收 `Rc<DesktopAssembly>`、本次 `GuestContext` 和 `LocalExecutor`，返回 `Result<Vec<Object>>`。返回集合必须与声明完全一致；公开和受限门面仍属于一个 core 组件、同一个 owner，不能复制状态权威

导出需要异步准备时，使用 `exports_async = export_provider`；函数返回 Future，宏显式等待。不能同时配置 `exports` 与 `exports_async`，多接口必须同时声明 `contracts`

初始化、导出函数保持普通 Rust 可读结构，不把长业务闭包塞进属性。Buffer／Window／Surface 等子能力仍是对象，不自动变成 core 组件；它们原来的 `Authority`、代码 owner 和内容 owner 检查继续存在

## 7. 使用服务

生成客户端继续提供语义方法：

```text
let name = Greeter::interface_id().key();
let caller = application.scope("caller", vec![name.clone()]).await?;
let greeter = GreeterClient::new(caller.require(&name).await?, caller.context())?;
let result = greeter.greet("世界".into()).await?;
caller.close().await?;
```

组件字段里的依赖已自动解析。这里的 `Scope` 是一次外部调用的生命周期，不是重复安装 Greeter

方法注入的 `GuestContext` 不进入 wire 参数。`client.in_context(caller)` 保留原对象和代次，只改变本次调用的资源记账上下文；不会解析同名新实现或增加目录权限

Rust、Lua 和原生模块仍调用同一份服务，不存在语言专属注册表

## 8. 动态清单与底层入口

普通 Rust 组件使用派生装配。运行时才知道接口的清单由 `PreparedAssembly::native` 保存 `Definition` 和激活工厂，再经 `component` 生成同一 core 组件定义

动态装配保留未知契约、语言工厂的 Continue 和自发布行为；依赖来自清单 `requires`，仍按原受限目录解析，不能以动态为由获得宿主控制面

`provide*`、`Loader::native` 仍是底层公开 API，供通用 Kernel、ABI、语言代次代理、测试和特殊运行时桥接使用。业务安装点不再手工复制依赖列表和客户端构造

## 9. 实际代码导航

### 跨ABI装配图与独立输入

`compat::assembly::AssemblyDefinition`声明`input: Shape`、名义`types`、完整
`requires/provides: Vec<Contract>`和`children: Vec<AssemblyInstance>`。
每个节点的`AssemblyFactory`指定开放Backend身份、版本、源码、执行限制和
`backend_options`；实例`inputs`不会混入语言选项。所有节点的工厂在
`Application::prepare_assembly(definition, inputs).await`期间冻结，不执行实例顶层

`PreparedGraph.install_in(&application, &parent, interfaces).await`等待整棵所有权
子树就绪，后代初始化失败会退役并回收新子图。取消观察也提交新子图释放请求。
低层`PreparedGraph.assembly(&application, interfaces)`返回普通`PreparedAssembly`，
仅用`install_prepared_in`时确认的是根节点，不承诺所有后代均就绪。子节点是真正的core所有权子组件，
可为自己选择其他已安装Backend；准备完成后移除Backend发现入口不改变这棵已准备子图

Lua激活签名是`function(ctx, inputs)`。完整装配返回一个自描述Object或Object列表；
对象必须与`provides`集合完全一致，同一次激活可共享一个VM状态。空提供集合可返回nil。
多阶段激活最终阶段才返回导出集合，Continue和异步inverse继续由core记账。
普通`compiled.component`和自发布旧入口没有这层严格导出集合检查

当前图按父节点激活后创建子节点，父节点的依赖应在激活前可用；不能让父节点依赖
尚未由自己创建的后代。图限制16层、256节点，同一图不能重复提供同名服务。
契约元数据登记不是服务发布；登记后实例失败不会抹去已登记描述，也不回滚外部文件写入

### 显式图管理能力

宿主在获得用户批准后构造`host::graph::GraphAuthority`，通过
`approve_graph_control(owner)`签发Object，再作为明确的能力委托给扩展。
普通Kernel和manifest不会自动获得管理能力，也不能自行声明trusted

`GraphControlClient`支持`inspect/define/prepare/difference/discard/mount/replace/retire/grant/revoke`。
管理器不按`agent.`、`app.`或`ui.`名称禁止新定义；显式可信全产品批准可替换现有产品策略。
revision覆盖本控制器，发现切换还校验旧provider epoch和完整导出集合。
候选绑定定义时的revision，过期mount或replace会拒绝；
撤销祖先授权会立即使现有Object和子委托失效，正在编译的请求也在发布前复核。
撤销管理权不会销毁已挂载的产品状态

无用候选通过`discard`释放编译工厂租约；方法不执行实例初始化或删除契约元数据

客户端方法返回外层调用`Result`和内层`GraphReply<T>`，内层保留结构化
`Committed/Revoked/RevisionConflict/ProviderConflict/Faulted/InvalidOperation/Assembly`
分支，不能用错误文本识别撤权。Committed表示发现已提交但后续处理失败，不能按未提交重试。
replace先在隔离realm激活完整候选，再原子切换整批发现和附属注册；失败不重跑旧工厂。
状态权威必须同时声明`composition.authority_<name>/v1`，经quiesce/drain、领域版本校验、
export/import、cutover/resume迁移；正常失败同步abort恢复旧权威。内置Coordinator、Desktop、
Journal策略保留稳定单写者；未知领域自行提供版本化状态合同。候选UI使用独立草稿，
不将文件或网络等外部初始化副作用冒称可回滚。批准与撤销见[可信扩展指南](../app/components/OPENNESS.md)

| 场景 | 位置 |
|---|---|
| 依赖绑定与客户端能力 | `compat/src/binding.rs` |
| 派生字段、输入及初始化生成 | `compat-macros/src/assembly.rs` |
| 装配准备、安装及动态桥接 | `host/src/assembly.rs` |
| 两个互相调用的最小组件 | `example/src/bin/components.rs` |
| 基础服务 | `orchestration/src/components/journal.rs`、`catalog.rs`、`workspace.rs` |
| 动态模型、工具与 Provider | `orchestration/src/components/model.rs`、`tool.rs`、`providers.rs` |
| 管理命令依赖注入 | `app/src/components/commands.rs` |
| Desktop 多接口共享权威 | `tui/src/components/desktop_service.rs` |
| 默认工作区及初始化 | `tui/src/components/workspace.rs` |
| 动态清单 | `app/src/components/loading.rs` |

接口格式和业务行为保持原约定：JSON Result 不改成桥接错误，已知对象使用 `ObjectRef`，回执使用 `TypedEffect`，输出转换失败不丢 `undo`。装配声明不会替代权限、取消、lease、generation 或 revision 检查
## 紧凑字段值

`Value::Map`与`Value::Record.fields`使用`ValueMap`，字段按名称有序。
可用`ValueMap::from([("name".into(), value)])`、迭代器`collect()`或
`BTreeMap<String, Value>::into()`构造；`get/get_mut/insert/remove`、
字符串索引、`iter/keys/values`及拥有型/借用型迭代与常见映射用法一致。
`BTreeMap::from(fields)`可转回标准集合。插入同名键返回旧值，收集同名键
保留最后值；外部ABI的重复字段由严格解码器拒绝，不经过覆盖归一化。
名义Record/Variant身份、完整字段校验和ABI格式不变。
