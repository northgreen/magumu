# 动态组件

agent、TUI和Lua工具使用同一core Runtime、执行器与契约目录。任务与窗口保留各自单写者，组件重激活不重放业务操作

## 加载

先`cargo build -p composition_language_lua`构建Lua语言组件，TUI输入：

```text
/component load packages/app/components/lua-runtime.json
/component load packages/app/components/model.json
/component load packages/app/components/panel.json
/component load packages/app/components/tool-presenter.json
/component load packages/app/components/scene.json
/component load packages/app/components/theme.json
/component reload example-panel
/component unload example-panel
/components 
```

`model.json`显式注册名为demo的示例模型，产生固定中文回复；生产没有默认演示模型。`panel.json`打开未知面板并注册`/panel-hello`。补全仍只补全不执行，无参数命令可在末尾加空格再提交

`/component list`显示受管组件的接口、不透明ID、状态、epoch和原生实例数，并单列保留代码租约。底层`app.components/v2.list()`返回类型化Inventory，不返回JSON文本；命令层负责最终文本展示

`tool-presenter.json`提供初始fs.read代次的只读屏幕展示，支持Compact/Detail，不重新读取文件；卸载后回退到内置行号/高亮。它通过 `ui.tool_binding_66732e72656164_1/v2` 获得签发的只读绑定，不获得工具execute。已替换该工具时，需按真实ToolSpec同步修改清单和脚本中的generation。完整契约见[工具展示接口](../../../doc/tui/TOOL_PRESENTERS.org)

`scene.json` 使用保留式节点创建布局并声明高亮组。
`theme.json` 独立提供配色，激活时通过已声明的
`ui.theme_registry/v1` 注册 `example-theme`，配色使用名义 Record。
加载后用 `/theme select example-theme` 显式选择；卸载会撤销该注册，
选中的主题退役时保留用户覆盖与颜色模式，经编译和CAS复核回到宿主 Frappe。注册回执由宿主随组件生命周期回收，旧回执按原注册 token 匹配。两者的内容与配色可分别管理，
完整协议见 [Surface 显示树](../../../doc/tui/SCENE.org)。

也可以把清单对象放进应用配置的可选`components`数组，默认空数组保持内置装配。配置中的路径相对配置文件；单独加载清单时相对清单文件。API type使用`target: {"kind":"adapter","api_type":"名称","version":3}`声明内部工厂协议，由Provider按名称选择，完整示例见[Provider指南](../../../doc/app/PROVIDERS.org)

```json
{
  "name": "demo-model",
  "backend": "lua",
  "backend_version": 2,
  "path": "model.lua",
  "target": {"kind": "model", "alias": "demo"},
  "requires": []
}
```

## 清单

- `name`：稳定模块名，同名加载表示替换
- `backend`：开放语言名称；`native`为稳定C ABI引导加载器，其余名称解析已装配的Backend组件
- `backend_version`：语言协议主版本；Lua使用2，原生引导加载器使用1
- `backend_options`：由Backend v2 Description中的OptionsSchema严格校验，默认空对象；进入运行时后为不携带能力的Data
- `limits`：instructions、wall_time_ms、memory_bytes、restricted_globals、no_stdout；宿主对所有脚本强制no_stdout，native不接受解释器限制
- `path`：脚本或原生动态库路径
- `target.kind`：`backend`（language/version）、`adapter`（api_type/version）、`model`（alias）、`context`、`tool`（完整ToolSpec，generation必须为0）、`service`（interface、可选contract、ui）或`assembly`（definition、inputs、ui）
- `requires`：显式授予的接口身份，包含主版本
- `entry`：仅原生通用服务使用，接收按requires顺序排列的对象能力，返回Null

未知字段、重复接口、循环依赖、无效版本及宿主控制能力授予属于配置错误。已有模型/上下文/工具协议由宿主提供；新服务可从模块自行发现契约，不必在清单重复字段和方法绑定。Lua激活函数返回`ctx:object(...)`即可由宿主发布

原生模块导出composition_module_v2，使用MessagePack ABI v2，契约必须匹配目标，旧模块须重编译。原生UI模块通过entry注册面板与命令。代码映像复制为不超过64MiB的不可变临时文件，随最后代码租约释放，可在原路径重新编译；模块须为自包含库，不能依赖相对原目录的动态库搜索

示例使用结构化接口：主题注册为ui.theme_registry/v1，模型、Surface及展示器等接口版本以各自契约为准。固定DTO通过ctx:record/variant构造，Option与空List显式保留，无符号整数使用ctx:integer。JSON用于用户清单与主动数据编码；通用契约自省返回结构化Contract。完整表示见[TUI协议](../../../doc/tui/PROTOCOLS.org)

## 生命周期与权限

各产品接口、未知状态迁移示例与热替换边界见[可信扩展与状态连续性](../../../doc/app/components/OPENNESS.org)

### 完整装配与可信profile

`assembly.definition`直接采用`composition_compat::assembly::AssemblyDefinition`：name、factory（backend/version/source/backend_options/limits）、input Shape、types、requires/provides Contract及children。每个child携带自己的definition和inputs，支持不同语言与多层子图。`target.inputs`为按input Shape检查的纯数据，不能自造Object/Handle；能力经宿主授予。Assembly的依赖和入口只在definition声明，外层requires必须为空、entry必须省略。语言工厂的源码来自definition，外层path不作语言源码读取；`backend=native`的完整Rust组件则从外层path加载动态库

### 同源 Rust 组件

同一份业务、接口和依赖声明可以通过 `Application::install` 内置安装，
也可以由仅调用 `Module::from_component` 的 cdylib 薄包部署。
现有 `/component load`、`/component reload`、`/component unload`
直接管理原生完整装配，无需另一个安装器、服务目录或配置版本

清单使用 `backend=native`、`backend_version=1` 和
`target.kind=assembly`，外层 `path` 指向平台动态库。
Manager 核对完整 `ComponentModule/v1` 工厂及冻结的
`definition/inputs`；`rust-component` 只是工厂描述中的部署标识，
不是需要预装的语言 Backend。普通 `service` 目标不能代替完整组件工厂

普通 JSON 输入保持原数据语义；包含 Record、Variant、Bytes 或需要区分
有符号／无符号整数时，使用严格 `$composition_input` version 1 封装。
封装由 `AssemblyInstance` 或 `assembly::input_json` 自动生成，
不要把名义 Record 改成普通 Map。未知版本、重复或多余字段、越界值和
嵌套能力都拒绝；详细预算见[组件输入](../../compat/README.md)

可直接运行的三层 Echo/Greeter 示例、正式清单生成和平台产物名称见
[共享双部署组件](../../dual-components/README.md)。真实工具展示器的
唯一业务和协议位于[工具展示组件](../../tool-presenter/README.md)，
对应薄包为 `tool-presenter-module`；TUI 仍按原工具代次校验展示绑定

同一owner可发布多个接口，实际发布集合必须与声明完全一致。所有子孙节点属于真实core所有权树；Backend发现替换不重建已有工厂，显式重载Assembly才创建新的实例

普通清单继续限制系统控制能力。用户可在TUI执行`/component trust /path/manifest.json`或以`--trust-component /path/manifest.json`明确批准全产品权限；批准只登记，不自动加载。批准绑定规范清单路径与name，持久于state/component-trust.json。之后使用`/component load`加载，`/component revoke 名称`实时撤销既有对象、目录及子委托能力，保留已挂载状态

全产品profile允许管理产品服务、策略及图，不固定禁止agent./app./ui.命名空间；仍检查ABI、契约、输入、代次和代码租约。可信脚本可用`ctx:capability('graph')`取得主体专属GraphControl，普通Kernel无此能力

替换先在隔离realm激活完整候选，提交时检查graph revision与旧/新提供者epoch，单个core批次切换全部发现。命令、动作、展示器及Buffer绑定在提交前保留旧注册，失败不重新运行旧工厂。Buffer、Surface、扩展草稿、局部键位及候选窗口在私有UI草稿中初始化，旧画面保持可用；提交同步复核内容revision、原owner、窗口/焦点/视口和键位版本，再一次导入。用户在候选期间编辑或改变窗口会明确产生冲突，保留用户修改和旧提供者。初始化报错只丢弃候选UI，不误报UI已被修改；文件、网络等外部副作用仍须由组件自己的事务或清理契约处理

Coordinator与Desktop替换的是控制门面，稳定状态仍由原单写者持有。候选须导出对应`composition.authority_<name>/v1`协议并使用宿主授予的`authority:<name>`连续性能力：quiesce/drain→export_state→validate_state/import_state→发现cutover→resume。状态通过结构化DTO和受管Object转交，不导出Rc或裸内存，不重建Session、Run、Buffer或工具事实；导入失败解除旧权威冻结，发现不切换。发现提交后resume失败明确报告PartialEffects，不假称已回滚

UI模块只在Desktop装配后加载，headless跳过UI项。替换保留草稿和已有窗口；卸载撤销注册并保留最后内容、标记离线。卸载不会自动恢复内置实现；需要重新加载所需服务

新模型别名在启动配置中声明，运行中的模型替换使用既有别名。通用服务、未知面板和命令支持直接运行时加载

requires复用原服务槽，不复制状态。跨语言回调保留消费者资源记账身份，但不会借用调用方的私有目录。公开命令目录可注册/列举，不能执行宿主命令；公共Desktop不能接管内置草稿或历史。模块管理仅供显式用户操作，不提供给模型工具

动态工具加载成功时已发布受管工具目录，不必先执行一次才能挂接展示组件。展示绑定只读，注册按实际ToolSpec代次；不同宿主运行的旧记录默认回退，不能凭相同数值generation复用新展示器

所有扩展均为可信代码，目录隔离不是恶意脚本或原生代码的操作系统沙箱。清理失败保留Faulted和代码租约，不强制卸载

Backend发现入口和编译工厂分离：入口替换或卸载只影响新的源码准备，不会停止或重激活已有VM。显式重载业务脚本才创建新实例；旧代次仍被工厂/对象/逆操作持有时保留代码。加载依赖参与启动排序和循环检查，但不变成脚本的重激活依赖。Lua运行时示例清单的库后缀为Linux.so，其他平台需修改路径，详见[语言组件](../../language-lua/README.md)

语言Backend与Factory使用v2结构化协议：describe直接返回Description，prepare接收Prepare（name/source/options/limits），不传递JSON文本。原生语言组件清单使用`target: {"kind":"backend","language":"lua","version":2}`；这与native引导加载器自身的backend_version=1分开

## 验证

`python3 packages/app/tests/pty_components.py`固定并启动app后才编译原生模型/面板，再同路径编译并加载第二版，检查真实回复、动态命令、卸载、终端恢复及宿主SHA256不变。测试只用本地工具链，不调用付费服务

`python3 packages/app/tests/pty_dual_components.py`晚编译正式共享组件和只读观察者，
验证名义输入、真实 Greeter→Echo→Child 业务、输入变化后的替换及代码租约归零。
`pty_runtime_manager.py`同时验证真实回环模型请求不因原生装配替换而重放。
物理映像、RSS 和分配验收独立见
[固定宿主与跨 ABI 实测](../../compat-native/tests/performance/README.md)
