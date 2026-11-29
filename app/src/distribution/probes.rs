//! 候选模块的真实无外网业务探测；所有对象都来自 CLI 的唯一宿主。
use super::{Error, component::probe_failure};
use composition_host::Application;

pub(super) async fn read_syntax(application: &Application) -> Result<(), Error> {
    use magumu_tool_presenter::syntax::{INTERFACE, Request, SyntaxClient};
    let scope = application
        .scope_root("official.syntax.check", vec![INTERFACE.into()])
        .await
        .map_err(Error::Abi)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(Error::Abi)?;
        let client = SyntaxClient::new(object, scope.context()).map_err(Error::Abi)?;
        let source = "fn main() { let value = 42; }";
        let lines = client
            .highlight(Request {
                source: source.into(),
                language: "rust".into(),
                live: false,
            })
            .await
            .map_err(Error::Abi)?;
        let text: String = lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
            .collect();
        let highlighted = lines.iter().flat_map(|line| &line.spans).any(|span| {
            span.style
                .groups
                .iter()
                .any(|group| group == "syntax.keyword")
        });
        if text != source || !highlighted {
            return Err(probe_failure(
                "magumu_syntax_module",
                "语法正文或关键字投影错误",
            ));
        }
        Ok(())
    }
    .await;
    let closed = scope.close().await.map_err(Error::Abi);
    result?;
    closed
}

pub(super) async fn read_vcs(application: &Application) -> Result<(), Error> {
    use magumu_agent::vcs::{DIRECTORY, DirectoryClient};
    let directory = tempfile::tempdir()
        .map_err(|source| super::io_error(std::path::Path::new("<vcs-probe>"), source))?;
    let scope = application
        .scope_root("official.vcs.check", vec![DIRECTORY.into()])
        .await
        .map_err(Error::Abi)?;
    let result = async {
        let object = scope.require(DIRECTORY).await.map_err(Error::Abi)?;
        let client = DirectoryClient::new(object, scope.context()).map_err(Error::Abi)?;
        let found = client
            .probe(directory.path().to_owned().into())
            .await
            .map_err(Error::Abi)?
            .map_err(|failure| probe_failure("magumu_vcs_module", format!("{failure:?}")))?;
        if found.is_some() {
            return Err(probe_failure(
                "magumu_vcs_module",
                "独立临时目录被误认作仓库",
            ));
        }
        Ok(())
    }
    .await;
    let closed = scope.close().await.map_err(Error::Abi);
    result?;
    closed
}
