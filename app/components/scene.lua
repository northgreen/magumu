-- 内容组件只声明语义组；颜色由独立theme提供者决定
return function(ctx)
    local groups = ctx:require('ui.highlights/v1')
    groups:declare(ctx:json_encode({
        {name = 'example.panel.title', purpose = '面板标题'},
        {name = 'example.panel.body', purpose = '面板正文'},
        {name = 'example.panel.surface', purpose = '面板背景和边框'},
    }))
    local desktop = ctx:require('ui.desktop/v1')
    local buffer = desktop:attach('example.scene', '保留式显示树')
    local surface = buffer:surface()
    surface:commit(ctx:json_encode({revision = surface:revision(), edits = {
        {op = 'put', node = {id = 1, content = {kind = 'scroll', child = 2}}},
        {op = 'put', node = {id = 2, highlight = 'example.panel.surface', content = {kind = 'box', child = 3, padding = 1, border = true}}},
        {op = 'put', node = {id = 3, content = {kind = 'column', children = {4, 5}, gap = 1}}},
        {op = 'put', node = {id = 4, highlight = 'example.panel.title', content = {kind = 'text', runs = {{text = '组件定义结构，主题提供配色'}}}}},
        {op = 'put', node = {id = 5, content = {kind = 'row', children = {6, 7}, gap = 2}}},
        {op = 'put', node = {id = 6, highlight = 'example.panel.body', geometry = {width = {kind = 'flex', weight = 1}}, content = {kind = 'text', runs = {{text = '左侧：普通正文与中文 👩‍💻'}}}}},
        {op = 'put', node = {id = 7, highlight = 'example.panel.body', geometry = {width = {kind = 'flex', weight = 2}}, content = {kind = 'text', runs = {{text = '右侧：只更新节点，不重建窗口'}}}}},
        {op = 'root', id = 1},
    }}))
    buffer:open(false)
    return ctx:object('{"interface":{"namespace":"example","name":"scene","major":1},"types":{},"methods":{"ready":{"arguments":[],"output":{"kind":"Null"}}}}', {ready = function() return nil end})
end
