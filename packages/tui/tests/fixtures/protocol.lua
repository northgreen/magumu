-- 测试夹具专用：按公开Shape构造协议值，不将请求/响应编解码为JSON文本
return function(ctx)
    local contracts = {}
    local null = ctx:variant('Option', 'none', nil).value
    local function list(values)
        return setmetatable(values or {}, {__composition_list = true})
    end
    local encode
    local function fields(shape, value, types)
        local output = {}
        value = value or {}
        for key, field in pairs(shape) do
            local input = value[key]
            if input == nil and key == 'version' then input = 1 end
            if input == nil and key == 'unknown' then input = 'exit_consume' end
            local index = tonumber(key:match('^_(%d+)$'))
            if input == nil and index then input = value[index + 1] end
            output[key] = encode(field, input, types)
        end
        for key, input in pairs(value) do
            if type(key) == 'string' and not shape[key]
                and key ~= 'kind' and key ~= 'op' then
                output[key] = input
            end
        end
        return output
    end
    local function variant(shape, value, types, name)
        local cases = shape.value
        local case, payload
        local tag = type(value) == 'table' and getmetatable(value)
        if tag and tag.__composition_variant then
            case, payload = value.case, value.value
            name = tag.__composition_variant
        elseif cases.none and cases.some then
            case = value == nil and 'none' or 'some'
            payload = value
            name = 'Option'
        elseif cases.ok and cases.error then
            if value.Ok ~= nil then case, payload = 'ok', value.Ok
            elseif value.Err ~= nil then case, payload = 'error', value.Err
            else case, payload = value.case, value.value end
            name = 'Result'
        else
            local requested = type(value) == 'string' and value
                or type(value) == 'table' and (value.kind or value.op or value.case)
            for candidate in pairs(cases) do
                if requested and candidate:lower() == requested:lower() then
                    case = candidate
                end
            end
            if not requested then
                if cases.Auto then case = 'Auto'
                elseif cases.Start then case = 'Start'
                elseif cases.Wrap then case = 'Wrap' end
            end
            assert(case, '夹具缺少枚举分支：' .. tostring(requested))
            payload = type(value) == 'table' and value or {}
        end
        assert(case and cases[case], '夹具枚举分支无效')
        return ctx:variant(name, case, encode(cases[case], payload, types))
    end
    encode = function(shape, value, types, name)
        if shape.kind == 'Ref' then
            local id = shape.value
            return encode(assert(types[id], id), value, types, id)
        elseif shape.kind == 'Record' then
            local output = fields(shape.value, value, types)
            return name and ctx:record(name, output) or output
        elseif shape.kind == 'Variant' then
            return variant(shape, value, types, name)
        elseif shape.kind == 'List' then
            local output = {}
            for i, item in ipairs(value or {}) do
                output[i] = encode(shape.value, item, types)
            end
            return list(output)
        elseif shape.kind == 'Map' then
            local output = {}
            for key, item in pairs(value or {}) do
                output[key] = encode(shape.value, item, types)
            end
            return output
        elseif shape.kind == 'Integer' then
            if type(value) == 'userdata' then return value end
            return ctx:integer(tostring(value or 0), shape.value.signed)
        elseif shape.kind == 'Null' then return null
        elseif shape.kind == 'String' then return value or ''
        elseif shape.kind == 'Bool' then return value or false
        elseif shape.kind == 'Dynamic' then return value == nil and null or value
        end
        return value
    end
    -- 内核反射返回composition.shape/v2名义Variant；仅在夹具中投影为
    -- 下方构造器使用的kind/value模型，绝不经JSON文本中转。
    local function shape_descriptor(shape)
        local kind = shape.case
        local payload = shape.value
        local value
        if kind == 'List' or kind == 'Map' then
            value = shape_descriptor(payload._0)
        elseif kind == 'Tuple' then
            value = {}
            for i, item in ipairs(payload._0) do
                value[i] = shape_descriptor(item)
            end
        elseif kind == 'Record' or kind == 'Variant' then
            value = {}
            for key, item in pairs(payload._0) do
                value[key] = shape_descriptor(item)
            end
        elseif kind == 'Ref' or kind == 'Object' then
            value = payload._0
        else
            value = payload
        end
        return {kind = kind, value = value}
    end
    local function describe(identity, object)
        if not contracts[identity] then
            -- describe是现有通用契约自省API；业务载荷不走JSON
            local description = object and ctx:describe_object(object) or ctx:describe(identity)
            local contract = {types = {}, methods = {}}
            for name, shape in pairs(description.types) do
                contract.types[name] = shape_descriptor(shape)
            end
            for name, method in pairs(description.methods) do
                local arguments = {}
                for i, shape in ipairs(method.arguments) do
                    arguments[i] = shape_descriptor(shape)
                end
                contract.methods[name] = {
                    arguments = arguments,
                    output = shape_descriptor(method.output),
                }
            end
            contracts[identity] = contract
        end
        return contracts[identity]
    end
    return {
        call = function(object, identity, method, arguments)
            local contract = describe(identity, object)
            local definition = assert(contract.methods[method])
            local values = {}
            for i, shape in ipairs(definition.arguments) do
                values[i] = encode(shape, arguments[i], contract.types)
            end
            return object[method](object, unpack(values))
        end,
        output = function(identity, method, value)
            local contract = describe(identity)
            return encode(contract.methods[method].output, value, contract.types)
        end,
        null = null,
        list = list,
    }
end
