-- 同一真实Assembly替换四个生产契约；计数接口让调用路径可观察
return function(ctx)
    local audit = ctx:require('test.openness_audit/v1')
    local original = ctx:require('test.context_baseline/v3')
    local contract = ctx:describe('agent.context/v7')
    local context_handlers = {}
    for method, _ in pairs(contract.methods) do
        local selected = method
        context_handlers[method] = function(args)
            audit:hit('context.' .. selected)
            return original[selected](original, unpack(args))
        end
    end
    local context = ctx:object(contract, context_handlers)
    local policy = ctx:object(ctx:describe('agent.policy/v3'), {
        -- 此替换夹具只验证普通授权；资源风险确认不能自动批准。
        resource_confirmation = function()
            error('resource confirmation requires the host user interaction')
        end,
        authorize = function()
            audit:hit('policy.authorize')
            local allowed = ctx:variant('agent.authorization/v3', 'Allowed', {})
            return ctx:variant('Result', 'ok', allowed)
        end,
    })
    local theme = ctx:object(ctx:describe('ui.theme_provider/v2'), {
        snapshot = function()
            audit:hit('theme.snapshot')
            return ctx:record('ui.theme.definition/v2', {
                palette = {audit = '#123456'}, groups = {},
            })
        end,
    })
    local callback = ctx:object(ctx:describe('plugin.callback_probe/v1'), {
        capture = function()
            return function()
                audit:hit('callback.invoke')
                return 'saved-callback'
            end
        end,
    })
    return {policy, context, theme, callback}
end
