-- 可信替换的代码所有者持有连续性能力，调用者不会借出自己的目录
return function(ctx, input)
    local state = ctx:capability('authority:' .. input.authority)
    local imported = nil
    local objects = {}
    for _, interface in ipairs(input.services) do
        local handlers = {}
        for method, _ in pairs(ctx:describe(interface).methods) do
            local selected = method
            local service_name = interface
            handlers[method] = function(args)
                assert(imported, '尚未导入状态')
                local service = imported.services[service_name]
                return service[selected](service, unpack(args))
            end
        end
        objects[#objects + 1] = ctx:object(ctx:describe(interface), handlers)
    end
    local protocol = 'composition.authority_' .. input.authority .. '/v1'
    local handlers = {}
    for method, _ in pairs(ctx:describe(protocol).methods) do
        local selected = method
        handlers[method] = function(args)
            return state[selected](state, unpack(args))
        end
    end
    handlers.validate_state = function(args)
        -- 未知服务自己声明领域版本；宿主不需要预知任务队列字段
        assert(args[1].snapshot.version == input.version, '不接受该领域版本')
        return state:validate_state(args[1])
    end
    handlers.import_state = function(args)
        assert(not input.fail_import, 'openness_import_rejected')
        local result = state:import_state(args[1])
        imported = args[1]
        return result
    end
    objects[#objects + 1] = ctx:object(ctx:describe(protocol), handlers)
    return objects
end
