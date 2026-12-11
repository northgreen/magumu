-- 内容只声明结构与语义高亮组；每个固定DTO保留名义身份
-- Desktop持有Buffer和节点修订，ActionRegistry路由原节点身份；组件不保存第二份UI状态
return function(ctx)
    -- 所有几何/节点字段均为无符号整数，Lua number不隐式冒充u64
    local function unsigned(value)
        if type(value) == 'number' then return ctx:integer(tostring(value), false) end
        if type(value) == 'table' then
            for key, item in pairs(value) do value[key] = unsigned(item) end
        end
        return value
    end
    local function record(name, fields) return ctx:record(name, unsigned(fields)) end
    local function list(items)
        return setmetatable(items or {}, {__composition_list = true})
    end
    local function option(value)
        return ctx:variant('Option', value and 'some' or 'none', value)
    end
    local function variant(name, case, fields)
        return ctx:variant('ui.scene.' .. name .. '/v2', case, unsigned(fields or {}))
    end
    local function geometry(weight)
        return record('ui.scene.geometry/v2', {
            width = weight and variant('size', 'Flex', {weight = weight}) or variant('size', 'Auto'),
            height = variant('size', 'Auto'), min_width = 0, min_height = 0,
            max_width = option(), max_height = option(), align = variant('align', 'Start'),
        })
    end
    local function text(value)
        return variant('content', 'Text', {
            runs = list({record('ui.scene.run/v2', {
                text = value, highlight = option(), groups = list(),
            })}), overflow = variant('overflow', 'Wrap'),
        })
    end
    local function put(id, content, highlight, click, weight)
        return variant('edit', 'Put', {node = record('ui.scene.node/v2', {
            id = id, content = content, highlight = option(highlight),
            click = option(click), geometry = geometry(weight),
        })})
    end
    local groups = ctx:require('ui.highlights/v2')
    local declarations = {}
    for name, purpose in pairs({title = '面板标题', body = '面板正文', surface = '面板背景和边框'}) do
        declarations[#declarations + 1] = ctx:record('ui.highlight.declaration/v2', {
            name = 'example.panel.' .. name, purpose = purpose,
        })
    end
    groups:declare(list(declarations))
    local buffer = ctx:require('ui.desktop/v4')
        :attach('example.scene', '保留式显示树')
    local surface = buffer:surface()
    local handler = ctx:object(ctx:describe('ui.action_handler/v2'), {
        invoke = function(args)
            local node = args[1].node.value
            assert(tostring(node.node) == '4')
            return '已点击原节点 #4 · revision ' .. tostring(node.revision)
        end,
    })
ctx:require('ui.actions/v3'):register(record('ui.action.descriptor/v3', {
  id = 'example.scene.inspect', name = '检查场景节点', scope = 'window',
  description = '查看节点点击来源', version = 1,
        parameters = ctx:variant('ui.schema.shape/v2', 'String', {}), types = {},
    }), handler)
    local click = record('ui.scene.action/v2', {
        id = 'example.scene.inspect', version = 1, arguments = 'inspect',
    })
    surface:commit(record('ui.scene.batch/v2', {
        revision = surface:revision(), edits = list({
            put(1, variant('content', 'Scroll', {child = 2})),
            put(2, variant('content', 'Box', {child = 3, padding = 1, border = true}), 'example.panel.surface'),
            put(3, variant('content', 'Column', {children = list({4, 5}), gap = 1})),
            put(4, text('组件定义结构，主题提供配色'), 'example.panel.title', click),
            put(5, variant('content', 'Row', {children = list({6, 7}), gap = 2})),
            put(6, text('左侧：普通正文与中文 👩‍💻'), 'example.panel.body', nil, 1),
            put(7, text('右侧：只更新节点，不重建窗口'), 'example.panel.body', nil, 2),
            variant('edit', 'Root', {id = 1}),
        }),
    }))
    buffer:open(false)
    -- 反射契约直接传结构值；Shape使用有名义身份的Variant
    return ctx:object({
        interface = {
            namespace = 'example', name = 'scene',
            major = ctx:integer('1', false),
        },
        types = {},
        methods = {ready = {
            arguments = list(),
            output = ctx:variant('composition.shape/v2', 'Null', {}),
        }},
    }, {
        ready = function() return nil end,
    })
end
