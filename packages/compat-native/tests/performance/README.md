# 固定宿主与跨ABI实测

本目录包含两项原生模块实测：`fixed_product` 验证未知固定宿主加载正式 ToolPresenter 模块的功能与物理卸载，`performance` 对比同源 Echo 组件的本地与 FFI 调用及编解码开销。这些测试使用共享根target，既不链接整个TUI，也不连接外部模型服务

```sh
export CARGO_TARGET_DIR="$PWD/target"
rtk cargo test -p composition_native --test fixed_product \
  --test performance -- --nocapture --test-threads=1
```

`fixed_product`先打印当前可执行文件SHA256，用nm核对不存在
`magumu_tool_presenter`、`magumu_tui`和`magumu_agent`的实现符号，随后用唯一包名离线晚编译正式
ToolPresenter薄入口。宿主仅通过ComponentModule的describe和运行时Contract构造数据，
通过通用Object调用project，不静态导入业务DTO或生成客户端。Option使用已有通用
Value协议的名义名称，仅覆盖有限已知字段，不适用于任意递归契约的通用表单生成

每轮核对完整输出形状、标记正文、InvalidOperation分类、同caller下旧提供者失效、
零实例和零端点；同时读取Linux的/proc/self/maps、VmRSS、VmHWM及线程数。
project使用不存在的.rs路径和已返回的Rust正文，实际验证syntax.keyword着色，
不会重新读取文件；卸载观测覆盖真实grammar/query计算，不只测试通用JSON投影。
代码租约释放不等同于操作系统已移除映像，功能测试不会把RSS观测伪装为零驻留门禁

默认测试包含独立物理卸载门禁，保留全部20轮观测，再要求没有
composition-module映像；也可以单独运行：

```sh
rtk cargo test -p composition_native --test fixed_product \
  -- --exact official_presenter_physical_unload_gate --nocapture
```

两个诊断对照仍使用同一宿主产物，独立进程运行：

```sh
RUNTIME_PROJECT_MODE=no-project rtk cargo test -p composition_native \
  --test fixed_product fixed_unknown_host_consumes_official_presenter -- --nocapture
RUNTIME_PROJECT_MODE=per-thread rtk cargo test -p composition_native \
  --test fixed_product fixed_unknown_host_consumes_official_presenter -- --nocapture
```

no-project只准备/激活/退役，不执行project。per-thread在每轮独立OS线程内部建立
LocalSet并调用业务，在join之后观测内核映像；它仅用作线程生命周期对照，不作为产品修复方案

`performance`使用同源Echo组件及相同生成客户端，对32、4096、65536字节请求分别
预热10次、执行1000次本地与FFI调用；数值仅反映该基准场景，不作为正式ToolPresenter业务耗时的替代值。
MessagePack严格encode/decode各自单列1000次，包含当前校验扫描成本。
默认dev/test无优化，数值只代表当前机器和并发负载，不构成release性能保证

System包装记录成功分配/重分配次数、请求字节及逻辑活跃字节峰值。
realloc按新布局请求字节计数；不统计malloc内部元数据或底层搬迁时的瞬时双份物理内存。
FFI宿主和cdylib各自装配计数器，分开报告，不能把宿主读数当作模块总量，
也不能把两个不同时间的峰值相加称为进程同时峰值。进程RSS/HWM由内核另行读取。
本地与FFI调用均包含输入clone、公开客户端和真实core调度

returned压力调用1000次后丢弃宿主句柄；abandoned在guest内创建1000个不转交宿主的
目标，单列实例内保留量。组件关闭要求模块活跃字节归零。随后20轮每轮创建/退役实例，
各调用100次returned和100次abandoned，要求实例、端点和内核版本化映像归零，记录RSS

测试守卫仅回收本次唯一包的库、depfile、deps和fingerprint及临时源码。
依赖缓存和其他工作线产物不属于守卫。只实现Linux/proc观测，不宣称其他平台实测
