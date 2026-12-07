use magumu::sources::{
    ProjectScope,
    prompts::{self, Catalog},
};
use magumu_run_controller::*;
use magumu_tui::{
    Bindings,
    components::{DesktopSession, command_registry as registry},
};
use std::{cell::RefCell, collections::BTreeMap, fs, rc::Rc};
struct Capture(Rc<RefCell<Vec<ModelRequest>>>);
impl Model for Capture {
    fn generate(
        &self,
        request: ModelRequest,
        events: tokio::sync::mpsc::Sender<ModelEvent>,
        _: tokio_util::sync::CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.borrow_mut().push(request);
        Box::pin(async move {
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Interrupted)
        })
    }
}
#[tokio::test(flavor = "current_thread")]
async fn managed_alias_completion_real_user_request_and_stale_generation() {
    tokio::task::LocalSet::new().run_until(async {
        let temporary = tempfile::tempdir().unwrap();
        let project = temporary.path().join("project");
        fs::create_dir_all(&project).unwrap();
        let global = temporary.path().join("global");
        fs::create_dir_all(global.join("presets")).unwrap();
        let path = global.join("presets/review.md");
        fs::write(&path,"---\nname: review\ndescription: review metadata\nparameters:\n  - name: topic\n    default: example\n---\nREVIEW {{topic}} {{{{literal}}}} $(literal)").unwrap();
        let catalog = Catalog::open(global,ProjectScope::discover(&project,&project,false).unwrap()).unwrap();
        let app = Application::new(); app.start().await.unwrap();
        prompts::service::install(&app,catalog.clone()).await.unwrap();
        let requests = Rc::new(RefCell::new(vec![]));
        let client = start_in_application(app.clone(), magumu_run_controller::AgentSettings::demo(), BTreeMap::from([("demo".into(),Rc::new(Capture(requests.clone())) as Rc<dyn Model>)]),
        Tools::in_application(app.clone()),Journal::memory(),Snapshot::default()).map(|started| started.client).unwrap();
        let agent = client.command(Command::CreateAgent {name:"test".into(),role:"reviewer".into(),
            model:"demo".into(),workspace:project}).await.unwrap();
        let desktop = DesktopSession::mount(&client,Bindings::default()).await.unwrap();
        prompts::commands::install(&app,&desktop.owner_context(),client.clone()).await.unwrap();
        let scope = app.scope_root("test.prompts",vec![registry::INTERFACE.into(),"ui.command_control/v3".into()]).await.unwrap();
        let directory = registry::CommandDirectoryClient::new(scope.require(registry::INTERFACE).await.unwrap(),scope.context()).unwrap();
        let control = registry::CommandControlClient::new(scope.require("ui.command_control/v3").await.unwrap(),scope.context()).unwrap();
        let commands = directory.snapshot().await.unwrap();
        let base = commands.iter().find(|s| s.name == "/prompt").unwrap();
        let alias = commands.iter().find(|s| s.name == "/prompt:review").unwrap();
        let invoke = |text:&str,generation| registry::Invocation {text:text.into(),generation,
            agent:Some(agent),window:None,buffer:None};
        let text = "/prompt use r";
        let values = directory.complete(registry::CompleteRequest {text:text.into(),cursor:text.len(),generation:base.generation})
            .await.unwrap().unwrap();
        assert_eq!(values[0].value,"review");
        assert!(values[0].description.contains("review.md"));
        let text = "/prompt:review e";
        let values = directory.complete(registry::CompleteRequest {text:text.into(),cursor:text.len(),generation:alias.generation})
            .await.unwrap().unwrap();
        assert_eq!(values[0].value,"example");
        assert!(matches!(control.execute(invoke("/prompt show review",base.generation)).await.unwrap().unwrap(),registry::Execution::Notice(_)));
        assert!(client.snapshot().await.unwrap().runs.is_empty());
        let output = control.execute(invoke("/prompt:review '用户主题'",alias.generation)).await.unwrap().unwrap();
        let registry::Execution::UserText(body) = output else { panic!("expected user data") };
        assert_eq!(body,"REVIEW 用户主题 {{literal}} $(literal)");
        let task = client.command(Command::CreateTask {title:body.clone(),acceptance:"".into(),parent:None,dependencies:vec![]}).await.unwrap();
        client.command(Command::Assign {task,agent,revision:0}).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5),async {
            while requests.borrow().is_empty() { tokio::time::sleep(std::time::Duration::from_millis(5)).await; }
        }).await.unwrap();
        let request = requests.borrow()[0].clone();
        assert!(request.messages.iter().any(|m| m.role == "user" && m.content.contains(&body)));
        assert!(request.messages.iter().filter(|m| m.role == "system").all(|m| !m.content.contains("REVIEW 用户主题")));
        catalog.reload().unwrap();
        assert!(control.execute(invoke("/prompt:review old",alias.generation)).await.unwrap().is_err());
        fs::remove_file(&path).unwrap();
        control.execute(invoke("/prompt reload",base.generation)).await.unwrap().unwrap();
        assert!(directory.snapshot().await.unwrap().iter().all(|s| s.name != "/prompt:review"));
        scope.close().await.unwrap(); desktop.close().await.unwrap(); client.shutdown().await.unwrap();
        app.shutdown().await.unwrap(); assert_eq!(app.executor().live_endpoints(),0);
    }).await;
}
