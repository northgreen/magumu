-- 问候服务：每次激活独占LuaJIT状态，只发布demo.greeter/v1
-- 回调通过实际caller使用Rust日志服务，不持有全局宿主能力
return function(ctx)
    assert(type(jit.version) == "string", "this example requires LuaJIT")
    ctx:provide("demo.greeter/v1", function(name, caller)
        -- Rust等待Lua期间在同一LocalSet线程异步回调Rust
        caller:call("demo.log/v1", "LuaJIT greets " .. name)
        return "hello " .. name .. " from " .. jit.version
    end)
end
