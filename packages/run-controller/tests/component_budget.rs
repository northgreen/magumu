//! 外部模型客户端共用宿主配额；排队取消不能影响正在生成的请求
use composition_compat::{
    ComponentValue, Effect, GuestContext, LocalExecutor, Object, Value as Wire,
};
use magumu_run_controller::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct QuotaProbe {
    active: Rc<Cell<usize>>,
    peak: Rc<Cell<usize>>,
    entered: Rc<Cell<usize>>,
    signal: Rc<tokio::sync::Notify>,
    release: CancellationToken,
}
impl QuotaProbe {
    fn export(
        &self,
        owner: GuestContext,
        executor: &LocalExecutor,
    ) -> composition_compat::Result<Object> {
        let probe = self.clone();
        Object::export(
            executor,
            owner,
            components::model::contract("shared"),
            move |context, method, args| {
                let probe = probe.clone();
                Box::pin(
                    async move { probe.invoke(context, method, args).await },
                )
            },
        )
    }
    async fn invoke(
        &self,
        context: GuestContext,
        method: String,
        mut args: Vec<Wire>,
    ) -> composition_compat::Result<Effect> {
        if method == "tokens" {
            TokenInput::from_value(args.remove(0))?;
            return Ok(Effect::read(Wire::Unsigned(1)));
        }
        ModelRequest::from_value(args.remove(0))?;
        let Wire::Object(observer) = args.remove(0) else {
            unreachable!()
        };
        self.active.set(self.active.get() + 1);
        self.peak.set(self.peak.get().max(self.active.get()));
        self.entered.set(self.entered.get() + 1);
        self.signal.notify_one();

        let result = tokio::select! {
            _ = self.release.cancelled() => Ok(()),
            _ = observer.invoke(&context, "cancelled", vec![]) => Err(Error::Cancelled),
        };
        if result.is_ok() {
            let event = ModelEvent::Finished.into_value()?;
            observer.invoke(&context, "push", vec![event]).await?;
        }
        self.active.set(self.active.get() - 1);
        Ok(Effect::read(result.into_value()?))
    }
}

fn generate(
    model: Rc<dyn Model>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::task::spawn_local(async move {
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);
        let request = ModelRequest {
            audit: None,
            thinking: None,
            cache_key: None,
            messages: vec![],
            tools: vec![],
            output_limit: Some(100),
        };
        model.generate(request, sender, cancel).await
    })
}

#[tokio::test]
async fn default_model_budget_allows_more_than_four_concurrent_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(Duration::from_secs(10), async {
                let application = Application::new();
                application.start().await.unwrap();
                let probe = QuotaProbe::default();
                let implementation = probe.clone();
                application
                    .provide(
                        components::model::contract("shared"),
                        move |owner, executor| {
                            let implementation = implementation.clone();
                            Box::pin(async move {
                                implementation.export(owner, &executor)
                            })
                        },
                    )
                    .await
                    .unwrap();
                let config = AgentSettings::demo();
                assert_eq!(config.max_per_model, None);
                let client = start_in_application(
                    application.clone(),
                    config,
                    BTreeMap::from([(
                        "shared".into(),
                        Rc::new(DemoModel) as Rc<dyn Model>,
                    )]),
                    Tools::in_application(application.clone()),
                    Journal::memory(),
                    Snapshot::default(),
                )
                .unwrap()
                .client;
                client.snapshot().await.unwrap();
                let mut requests = Vec::new();
                for count in 1..=6 {
                    let model = components::model::client(
                        application.clone(),
                        "shared",
                    );
                    requests.push(generate(model, CancellationToken::new()));
                    while probe.entered.get() < count {
                        probe.signal.notified().await;
                    }
                }
                assert_eq!(probe.active.get(), 6);
                assert_eq!(probe.peak.get(), 6);
                probe.release.cancel();
                for request in requests {
                    request.await.unwrap().unwrap();
                }
                assert_eq!(probe.active.get(), 0);
                client.shutdown().await.unwrap();
                application.shutdown().await.unwrap();
            })
            .await
            .unwrap();
        })
        .await;
}

#[tokio::test]
async fn external_model_clients_share_host_quota_and_cancel_while_queued() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let probe = QuotaProbe::default();
            let implementation = probe.clone();
            application
                .provide(
                    components::model::contract("shared"),
                    move |owner, executor| {
                        let implementation = implementation.clone();
                        Box::pin(async move {
                            implementation.export(owner, &executor)
                        })
                    },
                )
                .await
                .unwrap();
            let mut config = AgentSettings::demo();
            config.max_per_model = Some(1);
            let models = BTreeMap::from([(
                "shared".into(),
                Rc::new(DemoModel) as Rc<dyn Model>,
            )]);
            let client = start_in_application(
                application.clone(),
                config,
                models,
                Tools::in_application(application.clone()),
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            client.snapshot().await.unwrap();

            // 第一个请求占满配额，其余两个客户端只能等待宿主队列
            let first =
                components::model::client(application.clone(), "shared");
            let second =
                components::model::client(application.clone(), "shared");
            let third =
                components::model::client(application.clone(), "shared");
            let task = generate(first, CancellationToken::new());
            tokio::time::timeout(
                Duration::from_secs(2),
                probe.signal.notified(),
            )
            .await
            .unwrap();
            let waiting = generate(second, CancellationToken::new());
            let token = CancellationToken::new();
            let cancelled = generate(third, token.clone());
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let status = application.status().await.unwrap();
                    let requests = status
                        .fibers
                        .iter()
                        .filter(|fiber| fiber.name == "model.request")
                        .count();
                    if requests == 3 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert_eq!(probe.active.get(), 1);
            assert!(!waiting.is_finished());

            token.cancel();
            let result =
                tokio::time::timeout(Duration::from_secs(2), cancelled)
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(probe.active.get(), 1);

            // 释放原请求后只有未取消的等待者进入，峰值并发始终为1
            probe.release.cancel();
            task.await.unwrap().unwrap();
            waiting.await.unwrap().unwrap();
            assert_eq!(probe.entered.get(), 2);
            assert_eq!(probe.peak.get(), 1);
            assert_eq!(probe.active.get(), 0);
            client.shutdown().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
