return function(ctx)
    local service = ctx:require('demo.greeter/v1')
    local input = ctx:record('composition_native_demo::Message', {
        text = '无需重新编译宿主',
        sequence = ctx:integer('18446744073709551615', false)
    })
    local result = service:greet(input)
    assert(result.text == '原生组件：无需重新编译宿主')
    assert(tostring(result.sequence) == '18446744073709551615')
end
