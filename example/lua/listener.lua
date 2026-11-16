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
