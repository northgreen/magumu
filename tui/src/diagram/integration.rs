//! UI准备阶段的core调用，Scope关闭前后复核提供者，不跨await借用Ui
use crate::render::markdown::{self, Source};
use composition_compat::GuestContext;
use composition_host::Application;

pub(crate) async fn prepare_markdown(
    application: &Application,
    parent: &GuestContext,
    sources: Vec<Source>,
    source_detail: bool,
    preparation: super::Preparation,
) -> next_agent::Result<markdown::Prepared> {
    if !sources.iter().any(|source| {
        source
            .text
            .as_bytes()
            .windows(7)
            .any(|word| word.eq_ignore_ascii_case(b"mermaid"))
    }) {
        return markdown::prepare_guarded(sources, Some(preparation)).await;
    }
    let provider = application
        .provider(super::INTERFACE)
        .await
        .map_err(error)?;
    if provider.is_none() {
        return markdown::prepare_renderer(
            sources,
            None,
            "unavailable".into(),
            super::Options {
                source_detail,
                ..Default::default()
            },
            preparation,
        )
        .await;
    }
    let scope = application
        .scope_in(parent, "ui.diagram.prepare", vec![super::INTERFACE.into()])
        .await
        .map_err(error)?;
    let result = async {
        let object = scope.require(super::INTERFACE).await.map_err(error)?;
        let client = super::DiagramRendererClient::new(object, scope.context()).map_err(error)?;
        let options = super::Options {
            source_detail,
            ..Default::default()
        };
        let prepared = markdown::prepare_renderer(
            sources,
            Some(&client),
            format!("{provider:?}/{source_detail}"),
            options,
            preparation,
        )
        .await?;
        if application
            .provider(super::INTERFACE)
            .await
            .map_err(error)?
            != provider
        {
            markdown::invalidate_diagrams();
            return Err(next_agent::Error::Protocol(
                "拒绝已替换图表后端的迟到结果".into(),
            ));
        }
        Ok(prepared)
    }
    .await;
    let cleanup = scope.close().await.map_err(error);
    match (result, cleanup) {
        (Ok(prepared), Ok(())) => Ok(prepared),
        (Err(error), _) | (_, Err(error)) => Err(error),
    }
}
fn error(error: composition_compat::Error) -> next_agent::Error {
    next_agent::Error::Protocol(format!("图表组件：{error}"))
}
