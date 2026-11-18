-- 通用模型契约：普通agent循环使用同一观察对象、取消及并发预算
return function(ctx)
    return ctx:object(ctx:describe('agent.model_64656d6f/v1'), {
        tokens=function(args) return ctx:integer(tostring(#args[1]),false) end,
        generate=function(args)
            args[2]:push(ctx:json_encode({kind='Text',value='Lua组件模型已完成请求'}))
            args[2]:push(ctx:json_encode({kind='Finished'}))
            return '{"Ok":null}'
        end,
    })
end
