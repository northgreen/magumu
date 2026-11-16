-- Each activation gets its own LuaJIT state. Return an activation function.
return function(ctx)
    assert(type(jit.version) == "string", "this example requires LuaJIT")
    ctx:provide("demo.greeter/v1", function(name, caller)
        -- Reenter Rust asynchronously on the SAME thread while Rust awaits us.
        caller:call("demo.log/v1", "LuaJIT greets " .. name)
        return "hello " .. name .. " from " .. jit.version
    end)
end
