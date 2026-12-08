//! 资源候选先完整编译，再作为不可变快照交付；格式化路径没有文件读取。
use crate::{Argument, Error, Formatted, Locale, Message};
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use std::{collections::BTreeMap, sync::Arc};

type Bundle = FluentBundle<Arc<FluentResource>>;
type Key = (String, String);
const RESOURCE_LIMIT: usize = 256 * 1024;
const CATALOG_LIMIT: usize = 2 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Clone)]
struct Layer {
    resource: Arc<FluentResource>,
    replace: bool,
}

/// 可变的资源候选；构建失败时现有Catalog仍然可用。
#[derive(Clone, Default)]
pub struct CatalogBuilder {
    layers: BTreeMap<Key, Vec<Layer>>,
    bytes: usize,
}

impl CatalogBuilder {
    /// 登记已解析的候选层；build发布检查拒绝同语言重复消息。
    pub fn register(
        &mut self,
        namespace: &str,
        language: Locale,
        source: String,
    ) -> Result<(), Error> {
        self.insert(namespace, language, source, false)
    }

    /// 追加用户明确授予的覆盖层；普通扩展注册不得调用此控制入口。
    pub fn override_resource(
        &mut self,
        namespace: &str,
        language: Locale,
        source: String,
    ) -> Result<(), Error> {
        self.insert(namespace, language, source, true)
    }

    fn insert(
        &mut self,
        namespace: &str,
        language: Locale,
        source: String,
        replace: bool,
    ) -> Result<(), Error> {
        namespace_identity(namespace)?;
        let bytes = self.bytes.saturating_add(source.len());
        if source.len() > RESOURCE_LIMIT || bytes > CATALOG_LIMIT {
            return Err(Error::Limit("locale resource bytes".into()));
        }
        let resource = FluentResource::try_new(source)
            .map_err(|_| Error::InvalidResource(namespace.into()))?;
        if resource.entries().count() > 2048 {
            return Err(Error::Limit("locale resource entries".into()));
        }
        // 覆盖只允许跨资源层替换；同一文件里的重复消息仍属于配置错误。
        let resource = Arc::new(resource);
        let mut unique = FluentBundle::new_concurrent(vec![
            language.as_str().parse().expect("固定BCP-47语言标识"),
        ]);
        unique
            .add_resource(resource.clone())
            .map_err(|_| Error::DuplicateMessage(namespace.into()))?;
        self.layers
            .entry((namespace.into(), language.as_str().into()))
            .or_default()
            .push(Layer { resource, replace });
        self.bytes = bytes;
        Ok(())
    }

    /// 在发布前编译全部命名空间；revision由持有发布权的组件单调签发。
    pub fn build(&self, revision: u64) -> Result<Catalog, Error> {
        if revision == 0 {
            return Err(Error::Limit("locale revision starts at one".into()));
        }
        let mut bundles = BTreeMap::new();
        for (key, layers) in &self.layers {
            let mut bundle = FluentBundle::new_concurrent(vec![
                key.1.parse().expect("Locale只生成固定BCP-47标识"),
            ]);
            // 终端的单元格与选区不包含双向隔离标记；参数仍是纯数据。
            bundle.set_use_isolating(false);
            for layer in layers {
                if layer.replace {
                    bundle.add_resource_overriding(layer.resource.clone());
                } else {
                    bundle
                        .add_resource(layer.resource.clone())
                        .map_err(|_| Error::DuplicateMessage(key.0.clone()))?;
                }
            }
            bundles.insert(key.clone(), bundle);
        }
        self.validate_baselines(&bundles)?;
        Ok(Catalog {
            bundles: Arc::new(bundles),
            revision,
        })
    }

    fn validate_baselines(
        &self,
        bundles: &BTreeMap<Key, Bundle>,
    ) -> Result<(), Error> {
        for ((namespace, _), layers) in &self.layers {
            let baseline = bundles
                .get(&(namespace.clone(), Locale::Chinese.as_str().into()))
                .ok_or_else(|| Error::MissingBaseline(namespace.clone()))?;
            // 按最终覆盖后的value检查；属性和术语不能充当可显示的中文基线。
            for entry in
                layers.iter().flat_map(|layer| layer.resource.entries())
            {
                let fluent_syntax::ast::Entry::Message(message) = entry else {
                    continue;
                };
                let id = message.id.name;
                if baseline.get_message(id).and_then(|m| m.value()).is_none() {
                    return Err(Error::MissingBaseline(format!(
                        "{namespace}/{id}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// 已编译的共享资源；clone只共享资源，不复制完整语法树。
#[derive(Clone)]
pub struct Catalog {
    bundles: Arc<BTreeMap<Key, Bundle>>,
    revision: u64,
}

impl Catalog {
    /// 读取稳定资源修订；格式化、绘制和切换语言都不会改变它。
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// 按消息身份解析参数；缺译回退中文，缺参和未知ID明确报错。
    pub fn format(
        &self,
        locale: Locale,
        message: &Message,
    ) -> Result<Formatted, Error> {
        namespace_identity(&message.namespace)?;
        identity(&message.id)?;
        let (bundle, language) = self.select(locale, message)?;
        let pattern = bundle
            .get_message(&message.id)
            .and_then(|value| value.value())
            .ok_or_else(|| Error::MissingMessage(message.id.clone()))?;
        let arguments = arguments(message)?;
        let mut errors = Vec::new();
        let text = bundle
            .format_pattern(pattern, Some(&arguments), &mut errors)
            .into_owned();
        if !errors.is_empty() {
            return Err(Error::Format(message.id.clone()));
        }
        if text.len() > OUTPUT_LIMIT {
            return Err(Error::Limit("locale output bytes".into()));
        }
        Ok(Formatted {
            text,
            language,
            fallback: language != locale,
            revision: self.revision,
        })
    }

    fn select(
        &self,
        locale: Locale,
        message: &Message,
    ) -> Result<(&Bundle, Locale), Error> {
        for language in [locale, Locale::Chinese] {
            let key = (message.namespace.clone(), language.as_str().into());
            if let Some(bundle) = self.bundles.get(&key)
                && bundle
                    .get_message(&message.id)
                    .and_then(|message| message.value())
                    .is_some()
            {
                return Ok((bundle, language));
            }
        }
        Err(Error::MissingMessage(message.id.clone()))
    }
}

fn arguments(message: &Message) -> Result<FluentArgs<'_>, Error> {
    if message.arguments.len() > 32 {
        return Err(Error::Limit("locale argument count".into()));
    }
    let mut arguments = FluentArgs::new();
    for (key, value) in &message.arguments {
        identity(key)?;
        match value {
            Argument::Text(text) if text.len() <= OUTPUT_LIMIT => {
                arguments.set(key, text.as_str());
            }
            Argument::Number(value) if value.is_finite() => {
                arguments.set(key, *value);
            }
            _ => return Err(Error::Format(message.id.clone())),
        }
    }
    Ok(arguments)
}

fn identity(value: &str) -> Result<(), Error> {
    let valid = !value.is_empty()
        && value.len() <= 128
        && value.starts_with(|character: char| character.is_ascii_alphabetic())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte));
    valid
        .then_some(())
        .ok_or_else(|| Error::InvalidIdentity(value.into()))
}

fn namespace_identity(value: &str) -> Result<(), Error> {
    if value.len() > 128 {
        return Err(Error::InvalidIdentity(value.into()));
    }
    for segment in value.split('.') {
        identity(segment)?;
    }
    Ok(())
}
