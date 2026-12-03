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
) -> magumu_orchestration::Result<markdown::Prepared> {
    let (syntax_identity, syntax) =
        markdown::prepare_syntax(application, parent, &sources).await?;
    let (sources, needs_renderer) = markdown::needs_renderer(sources).await?;
    if !needs_renderer {
        markdown::select_syntax(&syntax_identity);
        return markdown::prepare_with_syntax(
            sources,
            Some(preparation),
            syntax,
        )
        .await;
    }
    let provider = application
        .provider(super::INTERFACE)
        .await
        .map_err(error)?;
    if provider.is_none() {
        return markdown::prepare_renderer(
            sources,
            None,
            format!("unavailable/{syntax_identity}"),
            super::Options {
                source_detail,
                ..Default::default()
            },
            preparation,
            syntax,
        )
        .await;
    }
    let scope = application
        .scope_in(parent, "ui.diagram.prepare", vec![super::INTERFACE.into()])
        .await
        .map_err(error)?;
    let result = async {
        let object = scope.require(super::INTERFACE).await.map_err(error)?;
        let client = super::DiagramRendererClient::new(object, scope.context())
            .map_err(error)?;
        let options = super::Options {
            source_detail,
            ..Default::default()
        };
        let prepared = markdown::prepare_renderer(
            sources,
            Some(&client),
            format!("{provider:?}/{source_detail}/{syntax_identity}"),
            options,
            preparation,
            syntax,
        )
        .await?;
        if application
            .provider(super::INTERFACE)
            .await
            .map_err(error)?
            != provider
        {
            markdown::invalidate_diagrams();
            return Err(magumu_orchestration::Error::Protocol(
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
fn error(error: composition_compat::Error) -> magumu_orchestration::Error {
    magumu_orchestration::Error::Protocol(format!("图表组件：{error}"))
}
