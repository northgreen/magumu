//! 普通组件只登记自己的资源；语言选择留给可信控制面。
use super::{Localization, state};
use composition_compat::{GuestContext, TypedEffect, component_interface};
use composition_host::{Application, Component};
use magumu_i18n::{Error, Formatted, Locale, Message};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// 组件资源登记和消息格式化入口，不授予全局语言写入权。
pub const INTERFACE: &str = "ui.localization/v1";
/// 仅供可信界面命令使用的语言控制接口。
pub const CONTROL: &str = "ui.localization_control/v1";

/// 单一语言的完整Fluent资源，使用拥有型文本跨ABI传递。
#[derive(
    Clone, Debug, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.locale.resource", version = 1)]
pub struct Resource {
    /// 此资源中的译文语言。
    pub language: Locale,
    /// 有界UTF-8 Fluent源码，不包含文件读取或脚本执行能力。
    pub text: String,
}

/// 一个owner认领的资源命名空间；同次提交包含中文基线与可选英文。
#[derive(
    Clone, Debug, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.locale.registration", version = 1)]
pub struct Registration {
    /// 稳定命名空间；ui由内置界面保留。
    pub namespace: String,
    /// 原子发布的语言资源，空集合和重复消息会被拒绝。
    pub resources: Vec<Resource>,
}

/// 当前显示语言和资源目录身份；不包含资源正文或用户参数。
#[derive(
    Clone, Debug, Serialize, Deserialize, composition_compat::ComponentValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.locale.status", version = 1)]
pub struct Status {
    /// 所选择的界面语言，缺译消息可以单独回退。
    pub language: Locale,
    /// 选择或可见资源改变时递增的修订。
    pub revision: u64,
    /// 已公开的组件命名空间，未提交候选保持不可见。
    pub namespaces: Vec<String>,
}

/// 按调用owner签发资源清理回执的公开门面。
#[derive(Component)]
pub struct LocaleService {
    #[input]
    localization: Localization,
}

#[component_interface(namespace = "ui", name = "localization", version = 1)]
impl LocaleService {
    /// 登记资源并返回原owner的精确清理回执；候选遵循Publication屏障。
    pub async fn register(
        &self,
        caller: GuestContext,
        resources: Registration,
    ) -> composition_compat::Result<TypedEffect<Result<(), Error>>> {
        let _lease = caller.core_owner().pin_live().await?;
        if resources.resources.is_empty() || resources.resources.len() > 8 {
            return Ok(TypedEffect::read(Err(Error::Limit(
                "locale resources".into(),
            ))));
        }
        self.localization.register(&caller, resources)
    }

    /// 使用当前语言格式化结构化消息，错误保留类型且不包含参数正文。
    pub fn format(
        &self,
        caller: GuestContext,
        message: Message,
    ) -> composition_compat::Result<Result<Formatted, Error>> {
        Ok(self
            .localization
            .view_for(&caller)
            .and_then(|view| view.catalog.format(view.language, &message)))
    }

    /// 查询已提交的语言与命名空间，拒绝暴露候选资源。
    pub fn status(&self) -> composition_compat::Result<Result<Status, Error>> {
        Ok(self.localization.status())
    }
}

/// 改变有效语言快照；宿主请求尾部可读取它，稳定system与原始历史保持原样。
#[derive(Component)]
pub struct LocaleControl {
    #[input]
    localization: Localization,
}

#[component_interface(
    namespace = "ui",
    name = "localization_control",
    version = 1
)]
impl LocaleControl {
    /// 按预期修订切换界面语言；冲突时保留原选择。
    pub fn select(
        &self,
        expected: u64,
        language: Locale,
    ) -> composition_compat::Result<Result<u64, Error>> {
        Ok(self.localization.select(expected, language))
    }

    /// 读取控制面对应的当前修订，供明确的读改写操作使用。
    pub fn status(&self) -> composition_compat::Result<Result<Status, Error>> {
        Ok(self.localization.status())
    }
}

pub(crate) async fn install(
    application: &Application,
    parent: &GuestContext,
    changes: watch::Sender<u64>,
) -> composition_compat::Result<Localization> {
    let localization = state::Localization::new(changes);
    application
        .install_in::<LocaleService>(
            parent,
            LocaleServiceInputs {
                localization: localization.clone(),
            },
        )
        .await?;
    application
        .install_in::<LocaleControl>(
            parent,
            LocaleControlInputs {
                localization: localization.clone(),
            },
        )
        .await?;
    Ok(localization)
}
