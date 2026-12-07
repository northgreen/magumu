use magumu_context::PromptInstructionsExt;
use magumu_run_controller::*;

const MAX_FIXTURE_BYTES: usize = 1024 * 1024;

/// 按实际 Request 计数生成 ASCII 正文；一次分配并显式限制大小。
pub fn history_at_soft_pressure(
    model: &dyn Model,
    mut prefix: Vec<Message>,
    tools: &[ToolSpec],
    budget: usize,
    count: usize,
) -> Vec<Message> {
    assert!(count > 0);
    let start = prefix.len();
    prefix.extend((0..count).map(|_| Message::text("assistant", "")));
    let fixed = model.input_tokens(&prefix, tools).unwrap();
    let target = budget * 9 / 10;
    let tokens = target.checked_sub(fixed).expect("历史正文预算须为正");
    let bytes = tokens.checked_mul(4).expect("ASCII 正文大小溢出");
    assert!(bytes <= MAX_FIXTURE_BYTES, "历史夹具超过 1MiB 上限");
    let body = "h".repeat(bytes / count);
    for message in &mut prefix[start..] {
        message.content = body.clone();
    }
    let measured = model.input_tokens(&prefix, tools).unwrap();
    assert!(measured > budget * 4 / 5, "夹具须超过软阈值");
    assert!(measured <= target, "夹具须保留硬预算余量");
    prefix.split_off(start)
}

/// 与 Worker 的稳定层和实时尾部一起计算历史负载。
pub fn runtime_history(
    config: &AgentSettings,
    root: &std::path::Path,
    model: &dyn Model,
    tools: &[ToolSpec],
    runtime: runtime_prompt::RuntimePrompt,
    count: usize,
) -> Vec<Message> {
    let mut system = PromptInstructions::for_role(&config.roles[1]);
    let mut runtime = runtime;
    runtime.workspace = root.display().to_string();
    runtime.tools = tools.iter().map(|tool| tool.name.clone()).collect();
    system.bind_runtime(runtime);
    let prefix = vec![
        Message::text("system", system.assemble()),
        Message::text("user", "<session-history>\n\n</session-history>"),
        Message::text("user", HISTORY_SINCE_EMPTY),
        runtime_context_message(&system.render_runtime(
            "Agent reader role reviewer\nConversationTurn 3 lease 0\n\
             Current Run ID: 4\nIncoming messages:\n",
        )),
    ];
    let budget = config.context_limit - config.output_reserve - 512;
    history_at_soft_pressure(model, prefix, tools, budget, count)
}
