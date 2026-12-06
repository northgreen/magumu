# 可信宿主组件示例

- `model.json`/`model.lua`：显式注册demo别名的示例模型服务，返回自描述Object；生产没有隐式同名模型。精确无符号token计数使用ctx:integer，模型事件须显式Finished
- `panel.json`/`panel.lua`：运行时发布宿主未知接口、受管Buffer和命令。清单只写接口身份，不重复绑定模块内类型；公开命令处理器只返回提示，不产生业务管理命令
- `tool-presenter.json`/`tool-presenter.lua`：通过只读工具绑定提供fs.read的compact/detail展示，不访问文件或执行工具。例子明确绑定初始generation=1；实际换代时同时更新清单requires与注册generation，不使用同名当前工具猜旧结果
- `scene.json`/`scene.lua`：通过Buffer.surface创建Scroll/Box/Column/Row/Text节点，内容组件只声明高亮组用途，不定义颜色或链接
- `theme.json`/`theme.lua`：独立ui.theme_provider/v2服务，返回名义Theme，不持有Desktop或theme_control；需要先加载Lua运行时，替换不重执行内容/模型

固定业务接口使用v2结构化Record/Variant，禁止json_encode/json_decode封包。DTO身份、字段和枚举大小写必须与doc/agent/PROTOCOL.org、doc/tui/PROTOCOLS.org一致；Option显式some/none、空List保留标记，无符号数使用ctx:integer。自定义ready等未改Shape的接口保留v1

反射契约直接传Value：ctx:describe返回值直接交给ctx:object；自定义契约使用结构table，major使用无符号整数，arguments保留List标记，output等Shape使用composition.shape/v2的Variant，不传JSON字符串

Lua清单显式使用backend_version=2；lua-runtime.json的target.version=2对应Backend/Factory结构化协议，native引导加载器自身仍为backend_version=1。用户配置JSON在宿主边界转换为Data，不作为语言describe/prepare载荷

完整Rust组件使用既有native assembly清单，外层path实际加载cdylib；工厂和
名义inputs从同源声明生成，不手抄依赖。输入封装严格保留Record/Variant和整数
类别，不能用Data转换擦除名义身份。运行时仍由原Manager和Application装配

这里是面向用户可加载的可信代码，不是恶意脚本沙箱。路径相对清单文件；requires是明确服务槽授予，禁止使用宿主控制接口。组件退役撤销命令和临时浮窗，保留用户Buffer最后内容及用户窗口
