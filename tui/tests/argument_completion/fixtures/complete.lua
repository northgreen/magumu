-- 参数提供者只返回自己的语义值；处理器一旦被误调用就令测试失败。
return function(ctx)
    local function list(values)
        return setmetatable(values, {__composition_list = true})
    end
    local function record(name, fields)
        return ctx:record(name, fields)
    end
    local directory = ctx:require('ui.commands/v3')
    local handler = ctx:object(ctx:describe('ui.command_handler/v2'), {
        invoke = function() error('补全不能执行handler') end,
    })
    local completer = ctx:object(ctx:describe('ui.argument_completer/v1'), {
        complete = function(args)
            local request = args[1]
            assert(request.parameter == 'VALUE')
            local values = list({record('ui.command.complete_value/v1', {
                revision = ctx:integer('1', false),
                value = 'Lua 中文 value',
                label = 'Lua候选',
                description = '来自组件自己的目录',
            })})
            return ctx:variant('Result', 'ok', values)
        end,
    })
    local entity = ctx:variant('ui.command.entity/v1', 'Custom', {_0 = 'own'})
    local kind = ctx:variant('ui.command.argument_kind/v1', 'Entity', {_0 = entity})
    local argument = record('ui.command.argument_spec/v1', {
        id = 'VALUE', kind = kind, optional = false,
    })
    local route = record('ui.command.route/v1', {
        arguments = list({argument}), options = list({}),
        placement = ctx:variant('ui.command.option_placement/v1', 'Anywhere', {}),
    })
    local syntax = record('ui.command.syntax/v1', {routes = list({route})})
    local spec = record('ui.command.description/v3', {
        name = '/lua-value', syntax = syntax, usage = 'VALUE',
        description = 'Lua只读参数补全',
        shortcut = ctx:variant('Option', 'none', nil),
        generation = ctx:integer('0', false),
    })
    directory:register_completed(spec, handler, completer)
end
