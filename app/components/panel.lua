-- 模块自行发布未知契约；固定业务载荷均为明确的Record/Variant
-- Buffer与命令注册归组件生命周期，退役撤销回调但保留用户最后可见内容
return function(ctx)
    local desktop = ctx:require('ui.desktop/v2')
    assert(not pcall(function() desktop:snapshot() end), '扩展不能读取全局草稿快照')
    local buffer = desktop:attach('example.panel', 'Lua扩展面板')
    buffer:update(buffer:revision(), '来自动态Lua组件的面板')
    buffer:open(false)
    local commands = ctx:require('ui.commands/v3')
    local handler = ctx:object(ctx:describe('ui.command_handler/v2'), {
        invoke = function(args)
            buffer:update(buffer:revision(), '命令已执行：' .. args[1].text)
            local notice = ctx:variant('ui.command.execution/v2', 'Notice', {
                _0 = '动态面板已更新'
            })
            return ctx:variant('Result', 'ok', notice)
        end,
    })
    commands:register(ctx:record('ui.command.description/v3', {
        syntax = ctx:record('ui.command.syntax/v1', {
            routes = setmetatable({}, {__composition_list = true}),
        }),
        name = '/panel-hello', usage = '', description = '更新Lua面板',
        shortcut = ctx:variant('Option', 'none', nil), generation = ctx:integer('0', false),
    }), handler)
    -- 空参数必须保留List标记，不能被解释为Map
    return ctx:object({
        interface = {
            namespace = 'example', name = 'panel',
            major = ctx:integer('1', false),
        },
        types = {},
        methods = {ready = {
            arguments = setmetatable({}, {__composition_list = true}),
            output = ctx:variant('composition.shape/v2', 'Null', {}),
        }},
    }, {
        ready = function() return nil end,
    })
end
