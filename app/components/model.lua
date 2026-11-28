-- 直接发送名义事件和Result；tokens接收结构化TokenInput
-- 每次generate先检查Text的业务Result，再显式发送Finished作为流终态
return function(ctx)
    -- ModelRequest/v3的thinking是显式Option；None沿用模型自己的策略
    return ctx:object(ctx:describe('agent.model_64656d6f/v5'), {
        tokens = function(args)
            local input = args[1]
            local size = input.case == 'Text' and #input.value.text or 1024
            return ctx:integer(tostring(size), false)
        end,
        generate = function(args)
            local reply = args[2]:push(ctx:variant('agent.model_event/v3', 'Text', {
                text = 'Lua组件模型已完成请求'
            }))
            if reply.case ~= 'ok' then return reply end
            return args[2]:push(ctx:variant('agent.model_event/v3', 'Finished', {}))
        end,
    })
end
