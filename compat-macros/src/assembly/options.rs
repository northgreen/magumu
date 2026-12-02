//! 装配属性先整体解析并拒绝冲突，再交给字段和部署生成器。
use syn::{DeriveInput, Expr, LitStr};

#[derive(Default)]
pub(super) struct Options {
    pub initialize: Option<Expr>,
    pub exports: Option<Expr>,
    pub async_exports: bool,
    pub contracts: Option<Expr>,
    pub identity: Option<Expr>,
    pub portable: bool,
    pub children: Option<Expr>,
    pub input_name: Option<LitStr>,
}

impl Options {
    pub fn parse(input: &DeriveInput) -> syn::Result<Self> {
        let mut options = Self::default();
        for attr in input
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("component"))
        {
            attr.parse_nested_meta(|meta| options.parse_option(meta))?;
        }
        options.validate(input)?;
        Ok(options)
    }

    fn parse_option(
        &mut self,
        meta: syn::meta::ParseNestedMeta,
    ) -> syn::Result<()> {
        if meta.path.is_ident("input_name") {
            if self.input_name.is_some() {
                return Err(meta.error("重复input_name"));
            }
            self.input_name = Some(meta.value()?.parse()?);
            return Ok(());
        }
        if meta.path.is_ident("portable") {
            if self.portable {
                return Err(meta.error("重复portable选项"));
            }
            self.portable = true;
            return Ok(());
        }
        let target = if meta.path.is_ident("initialize") {
            &mut self.initialize
        } else if meta.path.is_ident("exports")
            || meta.path.is_ident("exports_async")
        {
            self.async_exports = meta.path.is_ident("exports_async");
            &mut self.exports
        } else if meta.path.is_ident("contracts") {
            &mut self.contracts
        } else if meta.path.is_ident("identity") {
            &mut self.identity
        } else if meta.path.is_ident("children") {
            &mut self.children
        } else {
            return Err(meta.error("未知装配选项"));
        };
        if target.is_some() {
            return Err(meta.error("重复装配选项"));
        }
        *target = Some(meta.value()?.parse()?);
        Ok(())
    }

    fn validate(&self, input: &DeriveInput) -> syn::Result<()> {
        let error = if self.exports.is_some() != self.contracts.is_some() {
            "多接口必须同时声明contracts与exports"
        } else if self.exports.is_some() && self.identity.is_some() {
            "多接口身份由contracts提供"
        } else if (self.children.is_some() || self.input_name.is_some())
            && !self.portable
        {
            "children/input_name需要portable装配"
        } else if self.portable && self.async_exports {
            "portable导出只发布处理器，异步工作放到initialize"
        } else {
            return Ok(());
        };
        Err(syn::Error::new_spanned(input, error))
    }
}
