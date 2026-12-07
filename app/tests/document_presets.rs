//! 用户预设沿统一Reader保留正文与参数约束；模型专用模板保持独立。
use composition_host::Application;
use magumu::sources::{
    ProjectScope, SourceErrorKind, prompts::Catalog, reader::Reader,
};
use magumu_document_formats::{Formats, FormatsInputs};
use std::fs;

#[tokio::test(flavor = "current_thread")]
async fn builtin_org_and_external_preset_share_parameter_validation() {
    tokio::task::LocalSet::new().run_until(exercise()).await;
}

async fn exercise() {
    let directory = tempfile::tempdir().unwrap();
    let global = directory.path().join("global");
    let project = directory.path().join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(global.join("presets")).unwrap();
    let parameters = "[{name: who, description: 名称, default: λ}]";
    for (extension, prefix) in [("org", "#+"), ("rst", ":"), ("adoc", ":")] {
        let text = format!(
            "{prefix}name: {extension}\n{prefix}description: 预设\n\
             {prefix}parameters: {parameters}\n\n你好 {{{{who}}}} @literal\n"
        );
        fs::write(
            global.join(format!("presets/{extension}.{extension}")),
            text,
        )
        .unwrap();
    }
    let app = Application::new();
    app.start().await.unwrap();
    let component = app.install::<Formats>(FormatsInputs {}).await.unwrap();
    let reader = Reader::connect(&app).await.unwrap();
    let catalog = Catalog::open_async(
        global.clone(),
        ProjectScope::discover(&project, &project, true).unwrap(),
        Some(reader.clone()),
    )
    .await
    .unwrap();
    let frozen = catalog.snapshot();
    assert_eq!(frozen.generation, 1);
    assert_eq!(frozen.prompts.len(), 3);
    for name in ["org", "rst", "adoc"] {
        let body = catalog
            .expand_for_async(&project, name, frozen.generation, "")
            .await
            .unwrap();
        assert_eq!(body, "\n你好 λ @literal\n");
        let body = catalog
            .expand_for_async(&project, name, frozen.generation, "'é汉字'")
            .await
            .unwrap();
        assert_eq!(body, "\n你好 é汉字 @literal\n");
    }
    fs::write(
        global.join("presets/rst.rst"),
        ":name: rst\n:description: 预设\n\
         :parameters: [{name: who}, {name: who}]\n\nbody",
    )
    .unwrap();
    assert_eq!(
        catalog.reload_async().await.unwrap_err().kind,
        SourceErrorKind::InvalidFrontmatter
    );
    let retained = catalog.snapshot();
    assert_eq!(retained.generation, frozen.generation);
    assert_eq!(retained.prompts, frozen.prompts);
    assert_eq!(retained.conflicts, frozen.conflicts);
    reader.retire().await.unwrap();
    component.retire().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
