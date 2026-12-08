-- 只改变屏幕投影，原始工具输出仍由宿主管理
return function(ctx)
    local p = protocol(ctx)
    local registry = ctx:require('ui.tool_presenters/v2')
    local tool = ctx:require('TOOL_INTERFACE')
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v2'), {
        project = function(args)
            local request = args[1]
            assert(tostring(request.version) == '2')
            assert(request.mode.case == 'Compact' or request.mode.case == 'Detail')

            local label = 'READABLE_COUNT_42'
            if request.mode.case == 'Detail' then
                label = 'READABLE_DETAIL_42'
            end
            return p.output('ui.tool_presenter/v2','project',{
                lines = {{spans = {{text = label}}}}
            })
        end
    })
    p.call(registry,'ui.tool_presenters/v2','register',{REGISTRATION_DATA, tool, handler})
end
