-- 独立配色组件只提供数据，不拿Desktop或theme_control
return function(ctx)
    local theme = ctx:json_encode({
        palette = {accent = '#76d7b4', text = '#dadfd8', surface = '#172429'},
        groups = {
            ['example.panel.title'] = {kind = 'style', foreground = 'accent', add = {'bold'}},
            ['example.panel.body'] = {kind = 'style', foreground = 'text'},
            ['example.panel.surface'] = {kind = 'style', background = 'surface'},
        },
    })
    return ctx:object(ctx:describe('ui.theme_provider/v1'), {
        snapshot = function() return theme end,
    })
end
