# Lua语言支持组件

这个动态库提供Lua API Backend，解释器位于模块内部。`next-agents`正常依赖不链接`mlua`或`composition_lua`；无需Lua功能时只构建和运行宿主

## 构建与加载

```sh
cargo build -p next-agents
cargo build -p composition_language_lua
```

Linux产物为`target/debug/libcomposition_language_lua.so`，macOS为`.dylib`，Windows为`composition_language_lua.dll`。实际运行验证目前覆盖Linux

在应用version2配置的components数组中加入语言运行时，以及使用它的业务组件：

```json
[
  {
    "name": "lua-runtime",
    "backend": "native",
    "path": "../target/debug/libcomposition_language_lua.so",
    "target": {"kind": "backend", "language": "lua", "version": 2}
  },
  {
    "name": "example-model",
    "backend": "lua",
    "backend_version": 2,
    "backend_options": {},
    "path": "components/model.lua",
    "target": {"kind": "model", "alias": "demo"}
  }
]
```

路径相对配置文件；运行时也可依次`/component load runtime.json`和
`/component load model.json`。宿主不在运行时调用Cargo，动态库必须由用户构建并部署。
配置允许任意合法backend名称，未加载对应语言服务时明确返回UnknownBackend，
不回退到Lua或静态实现

语言运行时先于使用它的Adapter装配，宿主检查启动依赖循环。原生C ABI加载器是引导设施，不需要由另一种语言解释自身

## 生命周期

- 发现入口发布`composition.backend_6c7561/v2`，describe直接返回Description，prepare直接接收Prepare
- prepare只编译检查，不执行脚本顶层代码；返回`composition.language_factory/v2`
- 工厂instantiate接收结构化Instantiate，其kernel字段是宿主授予的Kernel对象，为一次激活创建独立Lua状态
- 已编译工厂和实例固定原代码代次；替换或卸载发现入口只影响后续prepare
- 现有VM、回调、在途调用不被重新激活，不重跑业务Run。只有显式重载业务脚本才创建新VM
- 业务实例先登记语言代码租约，再登记解释器释放责任，最后执行脚本；逆操作LIFO保证先结束用户清理，再释放VM和代码租约
- 脚本清理失败保留Faulted与原生代码，不能宣称卸载完成或强制清空解释器

运行时和脚本使用composition_module_v2的MessagePack ABI v2交换值与能力，
不跨库传Rust容器、trait object、解释器指针或Future。
旧原生模块及语言Backend须重编译，Backend与工厂契约均为v2，无JSON封包兼容回退。
旧业务句柄按业务激活代次拒绝；不能因语言运行时还存活而调用已结束脚本

语言协议（2026）固定DTO采用composition.language.oo/v2名义身份。
Description.limits使用Capability枚举集合，options使用只描述数据的OptionsSchema；
Prepare.options使用Data，只允许Map根节点，不携带对象、回调或名义标签。
Limits保留配置JSON的严格字段解析，组件间直接传值。
NativeValue直接转换DTO与二进制Wire，不把DTO编码成JSON文本

通用Kernel的context.describe/describe_metadata直接返回结构化Contract，
view.spawn接收结构化Definition；Lua的object/describe_object直接消费和返回契约值，
保留InterfaceId无符号major及Shape名义分支，不接受JSON文本回退。
显式json_encode/json_decode仅保留为外部JSON数据辅助接口

## Lua接口与执行限制

脚本形态与原兼容层保持一致：代码块返回`function(ctx)`，
可返回自描述Object，或逆操作函数与可选continuation。
ctx提供object、require/provide、call/invoke、JSON、精确整数、record/variant、
view/isolate/spawn/retire等能力；ctx:kernel()获取通用任务与流等内核对象

Record/Variant保留名义标签，完整u64不经过double，空列表和null不会混淆。带句柄的数据不能转成普通JSON泄露内部能力编号

组件可通过limits要求instructions、wall_time_ms、memory_bytes、restricted_globals、no_stdout。声明不支持相应限制的Backend会在实例化前拒绝，而不是降级执行；宿主对全部脚本强制no_stdout，防止污染终端

agent Lua工具经同一个Backend准备，强制200万指令、2秒、16MiB，关闭JIT、移除危险全局项和print。子脚本继承执行策略；这些是可信代码的合作式限制，不是恶意原生代码隔离沙箱。长寿命状态的指令/时间预算不会自动续期

所有动态库访问保持LocalSet单线程。每次请求使用独立Host调用通道，代码所有者的Kernel目录固定，不能借消费者的私有目录提权。工具prepare在协调器外执行，提交前重新检查Run lease、取消、角色与工具代次，撤权不等编译完成才生效

## 验证

```sh
cargo test -p composition_language_lua
cargo test -p next_agent --test lua_tools --test evolution --test language_permissions
cargo build -p next-agents
python3 app/tests/pty_components.py
cargo tree -p next-agents --edges normal -i mlua
```

runtime测试固定不含Lua的宿主后才构建动态库，比较宿主哈希、观察运行时离线及替换时脚本计数器连续；kernel/restricted/faults覆盖子组件预算、任务/流、逆操作次序、受限目录与清理失败保留。PTY在真实app中动态加载运行时，先替换/卸载语言入口再调用原脚本，显式重载业务脚本后才重置状态
