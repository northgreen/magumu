//! 配色提供者只返回主题数据；宿主负责验证/提交，不把theme_control授予普通组件
use super::super::theme_provider;
use super::*;
impl Appearance {
    /// 由现有提供者监视器置脏；普通按键只检查Cell，不查询core目录
    pub(crate) fn source_changed(&self) {
        self.source_dirty.set(true);
    }
    pub(crate) async fn refresh_source(
        &self,
        application: &Application,
        parent: &GuestContext,
    ) -> Result<()> {
        if !self.source_dirty.replace(false) {
            return Ok(());
        }
        let provider = application.provider(theme_provider::INTERFACE).await?;
        if self.state.borrow().source == provider {
            return Ok(());
        }
        self.state.borrow_mut().source = provider;
        let Some(provider) = provider else {
            return Ok(());
        };
        let scope = application
            .scope_in(
                parent,
                "ui.theme.read",
                vec![theme_provider::INTERFACE.into()],
            )
            .await?;
        let result = async {
            let object = scope.require(theme_provider::INTERFACE).await?;
            let Value::String(input) = scope.call(&object, "snapshot", vec![]).await? else {
                return Err(foreign("配色提供者必须返回主题JSON"));
            };
            let revision = self.theme().revision;
            let (theme, resolved) = Self::compile_theme(revision, input).await?;
            if application.provider(theme_provider::INTERFACE).await? != Some(provider) {
                self.source_changed();
                return Ok(());
            }
            self.commit_theme(revision, theme, resolved)?;
            Ok(())
        }
        .await;
        let cleanup = scope.close().await;
        result.and(cleanup)
    }
}
