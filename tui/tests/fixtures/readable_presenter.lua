-- 只改变屏幕投影，原始工具输出仍由宿主管理
return function(ctx)
    local registry = ctx:require('ui.tool_presenters/v1')
    local tool = ctx:require('TOOL_INTERFACE')
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v1'), {
        project = function(args)
            local request = ctx:json_decode(args[1])
            assert(request.version == 1)
            assert(request.mode == 'compact' or request.mode == 'detail')

            local label = 'READABLE_COUNT_42'
            if request.mode == 'detail' then
                label = 'READABLE_DETAIL_42'
            end
            return ctx:json_encode({
                lines = {{spans = {{text = label}}}}
            })
        end
    })
    registry:register([=[REGISTRATION_JSON]=], tool, handler)
end
