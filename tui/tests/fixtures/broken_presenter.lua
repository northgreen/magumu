-- 同名契约不是宿主签发的能力；真实绑定注册后，坏文档只能造成展示回退
return function(ctx)
    local registry = ctx:require('ui.tool_presenters/v1')
    local tool = ctx:require('TOOL_INTERFACE')
    local fake = ctx:object(ctx:describe('TOOL_INTERFACE'), {
        describe = function() return '' end
    })
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v1'), {
        project = function() return '{"unknown":true}' end
    })
    local descriptor = [=[REGISTRATION_JSON]=]

    local accepted = pcall(function()
        registry:register(descriptor, fake, handler)
    end)
    assert(not accepted, '伪造工具对象不能抢注')
    registry:register(descriptor, tool, handler)
end
