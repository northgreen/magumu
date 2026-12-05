-- 事件使用者：订阅效果归当前激活，退役时由Rust服务逆操作撤销监听
-- 返回的清理函数仍可调用显式注入的日志服务，不自行关闭共享执行器
return function(ctx)
    ctx:call("demo.events/v1", {
        op = "subscribe",
        callback = function(payload, caller)
            caller:call("demo.log/v1", "Lua A received " .. payload)
            return "lua-ack"
        end
    })
    return function(cleanup)
        cleanup:call("demo.log/v1", "Lua A cleanup")
    end
end
