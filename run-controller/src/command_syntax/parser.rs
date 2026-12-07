//! 执行与补全共享同一条语法遍历；RawTail以原始范围截取
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// 已定位参数，value为普通解码值或RawTail原文
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argument {
    /// 声明身份，选项开关使用--名称
    pub id: String,
    /// UTF-8原始范围
    pub range: Range<usize>,
    /// 参数值
    pub value: String,
}
/// 执行解析结果，不包含权限或业务状态租约
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCommand {
    /// 不含参数的原始命令词
    pub name: String,
    /// 匹配分支索引
    pub route: usize,
    /// 位置参数和选项值
    pub arguments: Vec<Argument>,
}
/// 由宿主确定的当前参数范围；扩展不能自行指定编辑范围
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterContext {
    /// 参数声明身份
    pub id: String,
    /// 当前整个token的范围；空参数为空范围
    pub range: Range<usize>,
    /// 光标前的解码值，用于前缀匹配
    pub prefix: String,
    /// 原始光标
    pub cursor: usize,
    /// 此位置允许的值域；分支可能给出多个值域
    pub kinds: Vec<ArgumentKind>,
    /// 前面的已解析参数
    pub preceding: Vec<Argument>,
}
impl CommandSyntax {
    /// 完整执行解析；不接受额外参数、重复/互斥选项及未闭合普通引号
    pub fn parse(&self, text: &str) -> Result<ParsedCommand, String> {
        self.validate()?;
        let tokens = tokenize(text);
        let command = tokens.first().ok_or("缺少命令词")?;
        let routes = self.effective_routes();
        for (index, route) in routes.enumerate() {
            if let Ok(state) = walk(route, text, &tokens[1..], true) {
                return Ok(ParsedCommand {
                    name: command.value.clone(),
                    route: index,
                    arguments: state.arguments,
                });
            }
        }
        Err(format!(
            "参数不符合语法：{} {}",
            command.value,
            self.usage()
        ))
    }
    /// 本地定位光标；不读取Snapshot、不建立Scope，不在RawTail内补选项
    pub fn locate(
        &self,
        text: &str,
        cursor: usize,
    ) -> Option<ParameterContext> {
        if cursor > text.len()
            || !text.is_char_boundary(cursor)
            || text.contains('\n')
        {
            return None;
        }
        let tokens = tokenize(text);
        let command = tokens.first()?;
        if cursor <= command.range.end {
            return None;
        }
        let active = tokens.iter().skip(1).find(|token| {
            token.range.start <= cursor && cursor <= token.range.end
        });
        let range = active
            .map(|token| token.range.clone())
            .unwrap_or(cursor..cursor);
        let prefix = active
            .map(|token| {
                tokenize(&text[token.range.start..cursor])
                    .first()
                    .map(|token| token.value.clone())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        let before = tokens
            .iter()
            .skip(1)
            .take_while(|token| {
                token.range.end <= range.start
                    && token.range.start < range.start
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut context: Option<ParameterContext> = None;
        for route in self.effective_routes() {
            let Ok(state) = walk(route, text, &before, false) else {
                continue;
            };
            // RawTail starts before the active token: even a leading @ is data.
            if state.raw {
                continue;
            }
            let mut expected = state.expected(route);
            expected.extend(state.options(route));
            for spec in expected {
                if matches!(spec.kind, ArgumentKind::RawTail { .. }) {
                    continue;
                }
                if let Some(context) = context.as_mut() {
                    if !context.kinds.contains(&spec.kind) {
                        context.kinds.push(spec.kind);
                    }
                } else {
                    context = Some(ParameterContext {
                        id: spec.id,
                        range: range.clone(),
                        prefix: prefix.clone(),
                        cursor,
                        kinds: vec![spec.kind],
                        preceding: state.arguments.clone(),
                    });
                }
            }
        }
        context
    }
    fn effective_routes(&self) -> impl Iterator<Item = &Route> {
        static EMPTY: Route = Route {
            arguments: vec![],
            options: vec![],
            placement: OptionPlacement::Anywhere,
        };
        self.routes
            .iter()
            .chain(self.routes.is_empty().then_some(&EMPTY))
    }
}
struct State {
    position: usize,
    pending: Option<ArgumentSpec>,
    seen: BTreeSet<String>,
    groups: BTreeMap<String, String>,
    arguments: Vec<Argument>,
    raw: bool,
}
impl State {
    fn new() -> Self {
        Self {
            position: 0,
            pending: None,
            seen: BTreeSet::new(),
            groups: BTreeMap::new(),
            arguments: vec![],
            raw: false,
        }
    }
    fn expected(&self, route: &Route) -> Vec<ArgumentSpec> {
        if let Some(spec) = &self.pending {
            return vec![spec.clone()];
        }
        let mut expected: Vec<_> = route
            .arguments
            .get(self.position)
            .cloned()
            .into_iter()
            .collect();
        for spec in &mut expected {
            if let ArgumentKind::RawSuggestions { source } = &spec.kind {
                spec.kind = ArgumentKind::Entity(source.clone());
            }
        }
        expected
    }
    fn options(&self, route: &Route) -> Vec<ArgumentSpec> {
        if self.pending.is_some()
            || !self.options_allowed(route)
            || (route.placement != OptionPlacement::Prefix
                && route
                    .arguments
                    .get(self.position)
                    .is_some_and(|arg| arg.kind.raw()))
        {
            return vec![];
        }
        route
            .options
            .iter()
            .filter(|option| {
                (option.repeatable || !self.seen.contains(&option.name))
                    && option.exclusive_group.as_ref().is_none_or(|group| {
                        self.groups
                            .get(group)
                            .is_none_or(|name| name == &option.name)
                    })
            })
            .map(|option| {
                ArgumentSpec::required(
                    option.name.clone(),
                    ArgumentKind::Literal(option.name.clone()),
                )
            })
            .collect()
    }
    fn options_allowed(&self, route: &Route) -> bool {
        match route.placement {
            OptionPlacement::Prefix => self.position == 0,
            OptionPlacement::Suffix => {
                route.arguments[self.position..].iter().all(|a| a.optional)
            }
            OptionPlacement::Anywhere => true,
        }
    }
}
fn walk(
    route: &Route,
    text: &str,
    tokens: &[Token],
    complete: bool,
) -> Result<State, ()> {
    let mut state = State::new();
    for token in tokens {
        if state.raw {
            break;
        }
        if let Some(spec) = state.pending.take() {
            consume(&mut state, &spec, token, text, complete)?;
            continue;
        }
        // 前置选项只在正文开始前解析；正文仍保留原始引号和后续选项。
        if let Some(spec) = route.arguments.get(state.position)
            && spec.kind.raw()
            && !(route.placement == OptionPlacement::Prefix
                && state.options_allowed(route)
                && route.options.iter().any(|o| o.name == token.value))
        {
            if route.placement == OptionPlacement::Prefix
                && state.options_allowed(route)
                && token.value.starts_with("--")
            {
                return Err(());
            }
            consume(&mut state, spec, token, text, complete)?;
            state.position += 1;
            continue;
        }
        if state.options_allowed(route)
            && let Some(option) =
                route.options.iter().find(|o| o.name == token.value)
        {
            if (complete && token.quote != Quote::None)
                || (!option.repeatable && state.seen.contains(&option.name))
                || option.exclusive_group.as_ref().is_some_and(|group| {
                    state
                        .groups
                        .get(group)
                        .is_some_and(|name| name != &option.name)
                })
            {
                return Err(());
            }
            state.seen.insert(option.name.clone());
            if let Some(group) = &option.exclusive_group {
                state.groups.insert(group.clone(), option.name.clone());
            }
            state.pending = option.value.clone();
            // 后缀选项开始后，省略的可选位置参数已确定，不能再倒回填入。
            if route.placement == OptionPlacement::Suffix {
                state.position = route.arguments.len();
            }
            if option.value.is_none() {
                state.arguments.push(Argument {
                    id: option.name.clone(),
                    range: token.range.clone(),
                    value: token.value.clone(),
                });
            }
            continue;
        }
        let spec = route.arguments.get(state.position).ok_or(())?;
        consume(&mut state, spec, token, text, complete)?;
        state.position += 1;
        consume_delimited_tail(route, &mut state, text, complete)?;
    }
    if complete
        && (state.pending.is_some()
            || route.arguments[state.position..]
                .iter()
                .any(|spec| !spec.optional))
    {
        return Err(());
    }
    Ok(state)
}

/// 显式 `--` 后只消费一个分隔字符；其余空白属于正文，不能经词法器裁掉。
/// 普通 RawTail 仍从首个非空白 token 开始，保持正则等既有参数的语义。
fn consume_delimited_tail(
    route: &Route,
    state: &mut State,
    text: &str,
    complete: bool,
) -> Result<(), ()> {
    let Some(spec) = route.arguments.get(state.position) else {
        return Ok(());
    };
    let after_delimiter = state.position.checked_sub(1).is_some_and(|index| {
        matches!(&route.arguments[index].kind, ArgumentKind::Literal(value) if value == "--")
    });
    if !spec.kind.raw() || !after_delimiter {
        return Ok(());
    }
    let end = state.arguments.last().ok_or(())?.range.end;
    let separator = text[end..].chars().next().filter(|c| c.is_whitespace());
    let Some(separator) = separator else {
        return if complete { Err(()) } else { Ok(()) };
    };
    let start = end + separator.len_utf8();
    if start == text.len() && !spec.optional {
        return Err(());
    }
    state.arguments.push(Argument {
        id: spec.id.clone(),
        range: start..text.len(),
        value: text[start..].to_owned(),
    });
    state.position += 1;
    state.raw = true;
    Ok(())
}

fn consume(
    state: &mut State,
    spec: &ArgumentSpec,
    token: &Token,
    text: &str,
    complete: bool,
) -> Result<(), ()> {
    let raw = spec.kind.raw();
    if !raw && complete && token.quote != Quote::None {
        return Err(());
    }
    let valid = match &spec.kind {
        ArgumentKind::Literal(value) => &token.value == value,
        ArgumentKind::Enum(values) => values.contains(&token.value),
        ArgumentKind::Integer { min, max } => token
            .value
            .parse::<u64>()
            .is_ok_and(|value| (*min..=*max).contains(&value)),
        _ => true,
    };
    if !valid {
        return Err(());
    }
    let range = if raw {
        token.range.start..text.len()
    } else {
        token.range.clone()
    };
    let value = if raw {
        text[range.clone()].into()
    } else {
        token.value.clone()
    };
    state.arguments.push(Argument {
        id: spec.id.clone(),
        range,
        value,
    });
    state.raw = raw;
    Ok(())
}
