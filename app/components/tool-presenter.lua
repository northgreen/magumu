-- 展示组件只读取收到的调用快照；不读取文件、不执行工具，也不接收整个会话
return function(ctx)
    local highlights = ctx:require('ui.highlights/v1')
    highlights:declare(ctx:json_encode({{name = 'ui.accent', purpose = '文件展示标题'}}))
    local directory = ctx:require('ui.tool_presenters/v1')
    local binding = ctx:require('ui.tool_binding_66732e72656164_1/v1')
    local handler = ctx:object(ctx:describe('ui.tool_presenter/v1'), {
        project = function(args)
            local request = ctx:json_decode(args[1])
            assert(request.version == 1)
            assert(request.mode == 'compact' or request.mode == 'detail')
            local execution = request.execution
            local output = type(execution.output) == 'table' and execution.output or {}
            local source = output.content or ''
            local maximum = request.mode == 'compact' and 12 or 200
            local lines = {{spans = {{text = '文件 ' .. (execution.arguments.path or ''), style = {groups = {'ui.accent'}}}}}}
            local count = 0
            for line in (source .. '\n'):gmatch('(.-)\n') do
                count = count + 1
                if count <= maximum then
                    lines[#lines + 1] = {spans = {{text = string.format('%5d │ %s', count, line)}}}
                end
            end
            if count > maximum then
                lines[#lines + 1] = {spans = {{text = '已折叠其余行；F5详情始终附带完整原始记录'}}}
            end
            return ctx:json_encode({lines = lines})
        end,
    })
    directory:register(ctx:json_encode({tool = 'fs.read', generation = 1}), binding, handler)
    return ctx:object('{"interface":{"namespace":"example","name":"tool_presenter","major":1},"types":{},"methods":{"ready":{"arguments":[],"output":{"kind":"Null"}}}}', {ready = function() return nil end})
end
