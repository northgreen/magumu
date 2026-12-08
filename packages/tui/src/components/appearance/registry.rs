//! 主题定义按注册回执持有；退役当前主题时原子切回内置默认配色
use super::*;
use composition_compat::portable::CallEffect;

pub(super) struct RegisteredTheme {
    pub token: u64,
    pub definition: Theme,
}

impl Appearance {
    /// 注册已验证的配色定义，清理回执只撤销本次注册
    pub(crate) async fn register_theme(
        &self,
        name: String,
        definition: Theme,
    ) -> Result<CallEffect<()>> {
        if name.is_empty()
            || name.len() > 128
            || !name.chars().all(|ch| {
                ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.')
            })
        {
            return Err(foreign("主题名称须为128字节内的字母、数字或-_."));
        }
        if matches!(name.as_str(), "frappe" | "provider") {
            return Err(foreign(format!("保留主题名称：{name}")));
        }
        Self::compile_theme(
            0,
            definition.clone(),
            crate::scene::highlight::ColorMode::Auto,
            self.terminal.clone(),
        )
        .await?;
        let token = {
            let mut state = self.state.borrow_mut();
            if state.registered.contains_key(&name) {
                return Err(foreign(format!("主题已注册：{name}")));
            }
            if state.registered.len() >= 256 {
                return Err(foreign("注册主题总数超过256"));
            }
            state.next = state.next.checked_add(1).ok_or(Error::Closed)?;
            let token = state.next;
            state
                .registered
                .insert(name.clone(), RegisteredTheme { token, definition });
            token
        };
        self.notify();
        let appearance = self.clone();
        Ok(CallEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    appearance.unregister_theme(&name, token).await
                })
            }),
        ))
    }

    async fn unregister_theme(&self, name: &str, token: u64) -> Result<()> {
        loop {
            let (expected, settings) = {
                let mut state = self.state.borrow_mut();
                if state.registered.get(name).map(|entry| entry.token)
                    != Some(token)
                {
                    return Ok(());
                }
                if state.settings.theme != name {
                    state.registered.remove(name);
                    drop(state);
                    self.notify();
                    return Ok(());
                }
                let mut settings = state.settings.clone();
                settings.theme = "frappe".into();
                (state.resolved.revision, settings)
            };
            let base = super::super::theme_provider::builtin_theme("frappe")
                .map_err(foreign)?;
            let (theme, resolved) =
                self.compile_candidate(expected, base, &settings).await?;
            let mut state = self.state.borrow_mut();
            if state.registered.get(name).map(|entry| entry.token)
                != Some(token)
            {
                return Ok(());
            }
            // 编译期间发生选择时重新观察，避免覆盖较新的用户提交
            if state.resolved.revision != expected {
                continue;
            }
            state.registered.remove(name);
            state.settings = settings;
            state.theme = theme;
            state.resolved = resolved;
            state.applied_source = None;
            state.applied_provider_revision = None;
            state.source = None;
            state.provider_revision = None;
            state.suppressed_source = None;
            state.versioned_source = false;
            state.source_error = None;
            drop(state);
            self.source_changed();
            self.notify();
            return Ok(());
        }
    }
}
