-- 只读展示器直接消费调用快照；原始结果仍由宿主管理
-- 注册精确绑定fs.read第1代，不读取文件、不执行工具，也不将新代次套到旧结果
return function(ctx)
    local function list(items)
        return setmetatable(items or {}, {__composition_list = true})
    end
    local function none() return ctx:variant('Option', 'none', nil) end
    local function style(accent)
        return ctx:record('ui.document.style/v2', {
            groups = list(accent and {'ui.accent'} or {}),
            foreground = none(), background = none(),
            add = ctx:integer('0', false), remove = ctx:integer('0', false),
        })
    end
    local function line(text, accent)
        return ctx:record('ui.document.line/v2', {
            spans = list({ctx:record('ui.document.span/v2', {
                text = text, style = style(accent),
            })}), style = style(), alignment = none(),
        })
    end
    ctx:require('ui.highlights/v2'):declare(list({ctx:record('ui.highlight.declaration/v2', {
        name = 'ui.accent', purpose = '文件展示标题',
    })}))
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v2'), {
        project = function(args)
            local request = args[1]
            assert(tostring(request.version) == '2')
            assert(request.mode.case == 'Compact' or request.mode.case == 'Detail')
            local execution = request.execution
            local output = execution.output.case == 'some' and execution.output.value or {}
            local source = output.content or ''
            local maximum = request.mode.case == 'Compact' and 12 or 200
            local lines = {line('文件 ' .. (execution.arguments.path or ''), true)}
            local count = 0
            for text in (source .. '\n'):gmatch('(.-)\n') do
                count = count + 1
                if count <= maximum then
                    lines[#lines + 1] = line(string.format('%5d │ %s', count, text))
                end
            end
            if count > maximum then
                lines[#lines + 1] = line('已折叠其余行；F5详情始终附带完整原始记录')
            end
            return ctx:record('ui.document/v2', {
                blocks = list(), lines = list(lines), items = list(), pages = list(),
            })
        end,
    })
    ctx:require('ui.tool_presenters/v2'):register(ctx:record('ui.tool_presenter.registration/v2', {
        tool = 'fs.read', generation = ctx:integer('1', false),
    }), ctx:require('ui.tool_binding_66732e72656164_1/v2'), handler)
    -- 自定义契约同样使用结构化反射，不经过JSON封包
    return ctx:object({
        interface = {
            namespace = 'example', name = 'tool_presenter',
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
