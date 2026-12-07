-- 主题只提供数据；空List与Option显式保留，不使用JSON载荷
-- 激活时注册完整Theme；选择与revision权威仍在宿主Appearance
return function(ctx)
    local function list(items)
        return setmetatable(items or {}, {__composition_list = true})
    end
    local function option(value)
        return ctx:variant('Option', value and 'some' or 'none', value)
    end
    local function style(foreground, background, bold)
        return ctx:variant('ui.theme.assignment/v2', 'Style', {
            foreground = option(foreground), background = option(background),
            add = list(bold and {ctx:variant('ui.theme.effect/v2', 'Bold', {})} or {}),
            remove = list(),
        })
    end
    local theme = ctx:record('ui.theme.definition/v2', {
        palette = {accent = '#76d7b4', text = '#dadfd8', surface = '#172429'},
        groups = {
            ['example.panel.title'] = style('accent', nil, true),
            ['example.panel.body'] = style('text'),
            ['example.panel.surface'] = style(nil, 'surface'),
        },
    })
    -- core持有注册回执，组件退役时撤销该主题
    ctx:require('ui.theme_registry/v1'):register('example-theme', theme)
    return ctx:object(ctx:describe('ui.theme_provider/v2'), {
        snapshot = function() return theme end,
    })
end
