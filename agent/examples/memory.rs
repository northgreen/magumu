//! 通过受管服务执行一轮内存对话。
use composition_compat::Result;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::Application;
use magumu_agent::content::Message;
use magumu_agent::model::{Finish, ModelEvent, Request, Thinking};
use magumu_agent::*;
use std::rc::Rc;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new().run_until(run()).await
}
async fn run() -> Result<()> {
    let application = Application::new();
    application.start().await?;
    let owner = application.scope("memory.example", vec![]).await?;
    let context = CallContext::local(
        owner.context(),
        owner.context(),
        application.executor(),
    );
    let model = Model(Rc::new(|ctx, (request, observer, _)| {
        Box::pin(async move {
            let client = ObserverClient::new(observer.object, ctx)?;
            let text = request
                .messages
                .first()
                .map(|message| message.text.clone())
                .unwrap_or_default();
            if let Err(error) = client.emit(ModelEvent::Delta(text)).await? {
                return Ok(Err(error));
            }
            client.emit(ModelEvent::Finish(Finish::stop())).await
        })
    }));
    let execution = ExecutionId("memory-example".into());
    let mut message = Message::assistant();
    message.role = "user".into();
    message.text = "内存执行".into();
    let turn = PreparedTurn {
        request: Request {
            id: "request".into(),
            messages: vec![message],
            tools: vec![],
            thinking: Thinking::Off,
            output_limit: None,
            cache_key: None,
        },
        model: ServiceRef::new(context.publish(Rc::new(model))?)?,
        tools: vec![],
        serial: false,
    };
    let memory = MemorySession::new(execution.clone(), turn);
    let (turns, facts) = memory.publish(&context, &owner).await?;
    let events = Events(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
    let services = Services {
        turns,
        facts,
        events: ServiceRef::new(context.publish(Rc::new(events))?)?,
    };
    let signal = ServiceRef::new(context.publish(Rc::new(Signal::default()))?)?;
    let object = context.publish(Rc::new(Loop::new(application.clone())))?;
    let outcome = LoopClient::new(object, context)?
        .run(Input { execution }, services, Control { signal })
        .await?;
    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(memory.snapshot().len(), 3);
    owner.close().await?;
    application.shutdown().await
}
