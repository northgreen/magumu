//! 内置资源仅解析一次；用户覆盖通过显式配置加载，不在绘制时探测文件。
use super::View;
use magumu_i18n::{Catalog, CatalogBuilder, Locale};
use std::sync::OnceLock;

pub(super) fn builder() -> CatalogBuilder {
    static BUILDER: OnceLock<CatalogBuilder> = OnceLock::new();
    BUILDER
        .get_or_init(|| {
            let mut builder = CatalogBuilder::default();
            for (language, source) in [
                (
                    Locale::Chinese,
                    include_str!("../../resources/locales/zh-CN.ftl"),
                ),
                (
                    Locale::English,
                    include_str!("../../resources/locales/en-US.ftl"),
                ),
            ] {
                builder
                    .register("ui", language, source.into())
                    .expect("内置Fluent资源必须通过独立解析测试");
            }
            builder
        })
        .clone()
}

pub(super) fn builtin() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        builder()
            .build(1)
            .expect("内置资源必须有中文基线且不存在重复消息")
    })
}

impl Default for View {
    fn default() -> Self {
        Self {
            catalog: builtin().clone(),
            language: Locale::Chinese,
        }
    }
}
