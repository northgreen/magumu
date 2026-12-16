-- 真正的候选策略：导入连续性服务，并通过显式能力记录导入/写入序号
return function(ctx, input)
    local authority = ctx:capability('authority:journal')
    local audit = ctx:require('test.journal_gate/v1')
    local imported = nil
    local journal = ctx:object(ctx:describe('agent.journal/v3'), {
        append = function(args)
            assert(imported, '尚未导入Journal')
            audit:policy(args[1].sequence)
            return imported.services['agent.journal/v3']:append(args[1], args[2])
        end,
    })
    local protocol = 'composition.authority_journal/v1'
    local handlers = {}
    for method, _ in pairs(ctx:describe(protocol).methods) do
        local selected = method
        handlers[method] = function(args)
            return authority[selected](authority, unpack(args))
        end
    end
    handlers.validate_state = function(args)
        assert(args[1].snapshot.version == input.version, 'Journal领域版本错误')
        return authority:validate_state(args[1])
    end
    handlers.import_state = function(args)
        audit:imported(args[1].snapshot.sequence)
        assert(not input.fail_import, 'journal_gate_import_rejected')
        local result = authority:import_state(args[1])
        imported = args[1]
        return result
    end
    return {journal, ctx:object(ctx:describe(protocol), handlers)}
end
