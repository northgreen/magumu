//! provider身份、revision与独立请求令牌共同验证；旧异步结果不能冒领新提交权
use super::super::theme_provider;
use super::*;

#[cfg(test)]
mod tests;

struct Candidate {
    provider: BindingId,
    interface: &'static str,
    revision: Option<u64>,
    request: u64,
    theme: Theme,
}

impl Appearance {
    pub(crate) async fn poll_source(
        &self,
        app: &Application,
        parent: &GuestContext,
    ) -> Result<()> {
        if self.state.borrow().versioned_source {
            self.source_changed();
        }
        self.refresh_source(app, parent).await
    }
    pub(crate) fn source_changed(&self) {
        self.source_dirty.set(true);
    }

    pub(crate) async fn refresh_source(
        &self,
        app: &Application,
        parent: &GuestContext,
    ) -> Result<()> {
        self.refresh_source_with(app, parent, false).await
    }

    pub(super) async fn refresh_source_with(
        &self,
        app: &Application,
        parent: &GuestContext,
        force: bool,
    ) -> Result<()> {
        if self.state.borrow().settings.theme != "provider"
            || !self.source_dirty.replace(false)
        {
            return Ok(());
        }
        let expected_request = self.state.borrow().source_request;
        let modern = app.provider(theme_provider::REVISIONED).await?;
        let (provider, interface) = if modern.is_some() {
            (modern, theme_provider::REVISIONED)
        } else {
            (
                app.provider(theme_provider::INTERFACE).await?,
                theme_provider::INTERFACE,
            )
        };
        if self.state.borrow().source_request != expected_request {
            return Ok(());
        }
        let Some(provider) =
            self.accept_discovery(modern.is_some(), provider, force)
        else {
            return Ok(());
        };
        self.read_source(
            app,
            parent,
            provider,
            interface,
            force,
            expected_request,
        )
        .await
    }

    fn accept_discovery(
        &self,
        modern: bool,
        provider: Option<BindingId>,
        force: bool,
    ) -> Option<BindingId> {
        let mut state = self.state.borrow_mut();
        // v3卸载保留画面；已有默认v2只有显式reload/选择才重新取得发现权
        if !modern && state.versioned_source {
            state.suppressed_source = provider;
            state.source = None;
            state.versioned_source = false;
            state.provider_revision = None;
            return None;
        }
        let Some(provider) = provider else {
            state.source = None;
            state.versioned_source = false;
            return None;
        };
        if !force
            && (state.suppressed_source == Some(provider)
                || (!modern && state.source == Some(provider)))
        {
            return None;
        }
        Some(provider)
    }

    async fn read_source(
        &self,
        app: &Application,
        parent: &GuestContext,
        provider: BindingId,
        interface: &'static str,
        force: bool,
        expected_request: u64,
    ) -> Result<()> {
        let before = self.theme().revision;
        let scope = app
            .scope_in(parent, "ui.theme.read", vec![interface.into()])
            .await?;
        let result = if self.state.borrow().source_request == expected_request {
            self.read_candidate(
                app,
                scope.context(),
                provider,
                interface,
                force,
                expected_request,
            )
            .await
        } else {
            Ok(())
        };
        let cleanup = scope.close().await;
        if let Err(error) = &result {
            // 另一轮已成功发布时，不把旧异步失败写成新主题的故障状态
            if self.theme().revision == before {
                self.state.borrow_mut().source_error = Some(error.to_string());
            }
        }
        result.and(cleanup)
    }

    async fn read_candidate(
        &self,
        app: &Application,
        context: GuestContext,
        provider: BindingId,
        interface: &'static str,
        force: bool,
        expected_request: u64,
    ) -> Result<()> {
        let object = context.require_object(interface).await?;
        let modern = interface == theme_provider::REVISIONED;
        let revision = if modern {
            Some(
                theme_provider::RevisionedThemeProviderClient::new(
                    object.clone(),
                    context.clone(),
                )?
                .revision()
                .await?,
            )
        } else {
            None
        };
        if self.state.borrow().source_request != expected_request {
            return Ok(());
        }
        let Some(request) =
            self.begin_attempt(provider, revision, modern, force)?
        else {
            return Ok(());
        };
        let theme = if modern {
            let input = theme_provider::RevisionedThemeProviderClient::new(
                object,
                context.clone(),
            )?
            .snapshot()
            .await?;
            if Some(input.revision) != revision {
                self.source_changed();
                return Ok(());
            }
            input.theme
        } else {
            theme_provider::ThemeProviderClient::new(object, context.clone())?
                .snapshot()
                .await?
        };
        let candidate = Candidate {
            provider,
            interface,
            revision,
            request,
            theme,
        };
        self.publish_source(app, &context, candidate).await
    }

    fn begin_attempt(
        &self,
        provider: BindingId,
        revision: Option<u64>,
        modern: bool,
        force: bool,
    ) -> Result<Option<u64>> {
        let mut state = self.state.borrow_mut();
        if !force
            && state.source == Some(provider)
            && state.provider_revision == revision
            && state.versioned_source == modern
        {
            return Ok(None);
        }
        state.source_request =
            state.source_request.checked_add(1).ok_or(Error::Closed)?;
        state.source = Some(provider);
        state.provider_revision = revision;
        state.versioned_source = modern;
        Ok(Some(state.source_request))
    }

    fn candidate_matches(&self, candidate: &Candidate) -> bool {
        let state = self.state.borrow();
        state.source == Some(candidate.provider)
            && state.provider_revision == candidate.revision
            && state.source_request == candidate.request
    }

    async fn candidate_live(
        &self,
        app: &Application,
        context: &GuestContext,
        candidate: &Candidate,
    ) -> Result<bool> {
        if !self.candidate_matches(candidate)
            || app.provider(candidate.interface).await?
                != Some(candidate.provider)
        {
            return Ok(false);
        }
        if let Some(expected) = candidate.revision {
            let object = context.require_object(candidate.interface).await?;
            let client = theme_provider::RevisionedThemeProviderClient::new(
                object,
                context.clone(),
            )?;
            if client.revision().await? != expected {
                return Ok(false);
            }
        }
        // 最后一次RPC仍是异步边界；发现查询完成后再同步复核请求令牌
        let provider = app.provider(candidate.interface).await?;
        Ok(provider == Some(candidate.provider)
            && self.candidate_matches(candidate))
    }

    async fn publish_source(
        &self,
        app: &Application,
        context: &GuestContext,
        candidate: Candidate,
    ) -> Result<()> {
        let settings = self.state.borrow().settings.clone();
        if settings.theme != "provider" {
            return Ok(());
        }
        let revision = self.theme().revision;
        let (theme, resolved) = self
            .compile_candidate(revision, candidate.theme.clone(), &settings)
            .await?;
        if !self.candidate_live(app, context, &candidate).await? {
            self.source_changed();
            return Ok(());
        }
        self.commit_theme(revision, theme, resolved)?;
        let mut state = self.state.borrow_mut();
        state.provider_theme = candidate.theme;
        state.applied_source = Some(candidate.provider);
        state.applied_provider_revision = candidate.revision;
        state.source_error = None;
        Ok(())
    }
}
