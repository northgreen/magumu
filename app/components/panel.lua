-- 模块自行发布未知契约，宿主只需配置接口身份和明确授予的依赖
return function(ctx)
    local desktop=ctx:require('ui.desktop/v1')
    assert(not pcall(function()desktop:snapshot()end),'扩展不能读取全局草稿快照')
    local buffer=desktop:attach('example.panel','Lua扩展面板')
    buffer:update(buffer:revision(),'来自动态Lua组件的面板')
    buffer:open(false)
    local commands=ctx:require('ui.commands/v1')
    local handler=ctx:object(ctx:describe('ui.command_handler/v1'),{
        invoke=function(args)
            local request=ctx:json_decode(args[1])
            buffer:update(buffer:revision(),'命令已执行：'..request.text)
            return '动态面板已更新'
        end,
    })
    commands:register(ctx:json_encode({name='/panel-hello',usage='',description='更新Lua面板'}),handler)
    return ctx:object('{"interface":{"namespace":"example","name":"panel","major":1},"types":{},"methods":{"ready":{"arguments":[],"output":{"kind":"Null"}}}}',{ready=function() return nil end})
end
