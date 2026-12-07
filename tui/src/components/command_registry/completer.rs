//! 参数提供者仅返回语义值，宿主决定范围与引用；不提供命令执行入口
use super::*;

/// 宿主向目录请求本命令的候选；目录重新定位参数，不信任外部范围
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "ui.command.complete_request", version = 1)]
pub struct CompleteRequest {
    /// 当前命令原文，仅交目录定位，不转发整个草稿给参数提供者
    pub text: String,
    /// UTF-8光标
    pub cursor: usize,
    /// 原命令注册代次
    pub generation: u64,
}
/// 已解析的普通前置参数，不包含RawTail正文
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "ui.command.complete_argument", version = 1)]
pub struct CompleteArgument {
    /// 声明身份
    pub id: String,
    /// 解码值
    pub value: String,
}
/// 参数提供者只接收本命令当前参数和前置普通参数
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "ui.command.complete_input", version = 1)]
pub struct CompleteInput {
    /// 当前参数身份
    pub parameter: String,
    /// 光标前解码前缀
    pub prefix: String,
    /// 已解析前置参数
    pub arguments: Vec<CompleteArgument>,
}
/// 值候选不携带范围、命令词、执行能力或任意编辑
#[derive(Clone, Debug, PartialEq, Eq, composition_compat::ComponentValue)]
#[component_value(name = "ui.command.complete_value", version = 1)]
pub struct CompleteValue {
    /// 自有目录的实际修订；接受前重新查询并比较
    pub revision: u64,
    /// 语义值，由宿主引用后插入当前单个token
    pub value: String,
    /// 面向用户的候选名
    pub label: String,
    /// 有界说明
    pub description: String,
}
/// 扩展实现该生成契约；默认本地实现仅用于契约声明
pub struct ArgumentCompleter;
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl ArgumentCompleter {
    /// 只读候选方法；宿主不授予handler或模型能力
    pub fn complete(
        &self,
        _request: CompleteInput,
    ) -> composition_compat::Result<Result<Vec<CompleteValue>>> {
        Ok(Ok(vec![]))
    }
}
impl Registry {
    pub(super) async fn complete(
        &self,
        caller: GuestContext,
        request: CompleteRequest,
    ) -> Result<Vec<CompleteValue>> {
        use crate::command_syntax::{ArgumentKind, PathBase, tokenize};
        if request.text.len() > 65536 {
            return Err(Error::InvalidArguments("补全请求超限".into()));
        }
        let name = tokenize(&request.text)
            .first()
            .map(|token| token.value.clone())
            .ok_or_else(|| Error::InvalidArguments("缺少命令词".into()))?;
        let entry = self
            .entries
            .borrow()
            .get(&name)
            .cloned()
            .ok_or_else(|| Error::Unknown("命令已卸载".into()))?;
        if entry.spec.generation != request.generation {
            return Err(Error::InvalidTransition("命令注册代次已变化".into()));
        }
        let context = entry
            .spec
            .syntax
            .locate(&request.text, request.cursor)
            .ok_or_else(|| {
            Error::InvalidArguments("当前参数不可补全".into())
        })?;
        if !context.kinds.iter().any(|kind| {
            matches!(
                kind,
                ArgumentKind::Entity(_)
                    | ArgumentKind::Path {
                        base: PathBase::Configuration,
                        ..
                    }
            )
        }) {
            return Ok(vec![]);
        }
        let Some(object) = &entry.completer else {
            return Ok(vec![]);
        };
        let _lease = entry
            .owner
            .pin_live()
            .await
            .map_err(|error| bridge(error.into()))?;
        self.validate_current(&name, &entry)?;
        let input = CompleteInput {
            parameter: context.id,
            prefix: context.prefix,
            arguments: context
                .preceding
                .into_iter()
                .map(|arg| CompleteArgument {
                    id: arg.id,
                    value: arg.value,
                })
                .collect(),
        };
        let client = ArgumentCompleterClient::new(object.clone(), caller)
            .map_err(bridge)?;
        // 候选不能占满唯一的后台查询槽。超时只停止等待；已接受调用的
        // 生命周期仍由 core 排空，不能强行丢弃扩展可能产生的回执。
        let values = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            client.complete(input),
        )
        .await
        .map_err(|_| {
            Error::InvalidTransition("参数候选提供者超过100ms预算".into())
        })?
        .map_err(bridge)??;
        self.validate_current(&name, &entry)?;
        validate_values(&values)?;
        Ok(values)
    }
}
/// 大小与控制符校验在发布菜单之前，值仍须经过宿主的单token引用
pub(crate) fn validate_values(values: &[CompleteValue]) -> Result<()> {
    if values.len() > 100 {
        return Err(Error::InvalidOutput("候选最多100项".into()));
    }
    let mut bytes = 0;
    let mut seen = std::collections::BTreeSet::new();
    for value in values {
        crate::command_syntax::quote_value(&value.value)
            .map_err(Error::InvalidOutput)?;
        bytes +=
            value.value.len() + value.label.len() + value.description.len();
        if bytes > 65536
            || value.label.len() > 256
            || value.description.len() > 512
            || value
                .label
                .chars()
                .chain(value.description.chars())
                .any(char::is_control)
            || !seen.insert(&value.value)
        {
            return Err(Error::InvalidOutput(
                "候选重复、控制符或超出预算".into(),
            ));
        }
    }
    Ok(())
}
