-- 同名契约不是宿主签发的能力；真实绑定注册后，坏文档只能造成展示回退
return function(ctx)
    local p = protocol(ctx)
    local registry = ctx:require('ui.tool_presenters/v2')
    local tool = ctx:require('TOOL_INTERFACE')
    local fake = ctx:object(ctx:describe('TOOL_INTERFACE'), {
        describe = function() return '' end
    })
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v2'), {
        project = function() return ctx:record('ui.document/v2',{unknown=true}) end
    })
    local descriptor = REGISTRATION_DATA

    local accepted = pcall(function()
        p.call(registry,'ui.tool_presenters/v2','register',{descriptor, fake, handler})
    end)
    assert(not accepted, '伪造工具对象不能抢注')
    p.call(registry,'ui.tool_presenters/v2','register',{descriptor, tool, handler})
end
