//! 可执行组合根：解析 CLI，冻结可信来源，再装配同一 Application
//!
//! 单线程 LocalSet 承载非 Send 组件；业务状态由 Coordinator/Journal 持有
//! 无界面等待和 TUI 共用关闭路径，诊断守卫最后释放，早于 main 的 process::exit
use composition_compat::ExportObject;
use magumu::configuration;
use magumu::sources::{
    self, ConfigSelection, InstructionLoader, InstructionStore, ProjectScope,
    UserDirectories,
};
use magumu_agent::*;
mod components;
mod logging;
mod presentation;
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let _installation_lease = match runtime_lease() {
        Ok(lease) => lease,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let result = tokio::task::LocalSet::new().run_until(run()).await;
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn runtime_lease() -> Result<Option<magumu::distribution::RuntimeLease>> {
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("config" | "modules" | "migrate")
    ) {
        return Ok(None);
    }
    magumu::distribution::RuntimeLease::current()
        .map_err(|error| Error::Configuration(error.to_string()))
}

fn record_ui_setup_stage(stage: &'static str, started: std::time::Instant) {
    tracing::debug!(
        event = "app_ui_setup_stage",
        stage,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "应用界面扩展已就绪"
    );
}

/// 装配前的配置错误直接返回；启动后的结果与 Application 关闭结果一起检查
async fn run() -> Result<()> {
    let runtime_time = std::time::SystemTime::now();
    if std::env::args().nth(1).as_deref() == Some("migrate") {
        return sources::migration::command(std::env::args().skip(2));
    }
    if std::env::args().nth(1).as_deref() == Some("config") {
        return configuration::command(std::env::args().skip(2));
    }
    if std::env::args().nth(1).as_deref() == Some("modules") {
        return magumu::distribution::command(std::env::args().skip(2)).await;
    }
    let mut arguments = std::env::args().skip(1);
    let model_command = if std::env::args().nth(1).as_deref() == Some("models")
    {
        arguments.next();
        let command = arguments.next().unwrap_or_else(|| "list".into());
        if !matches!(command.as_str(), "list" | "discover") {
            return Err(Error::Configuration(
                "models list|discover --provider NAME".into(),
            ));
        }
        Some(command)
    } else {
        None
    };
    let mut discovery_provider = None;
    let mut discovery_cache = None;
    let mut config_path = None;
    let mut trust_project = false;
    let mut restrict_project = false;
    let mut review_project = false;
    let mut trust_components = Vec::new();
    let mut requested_model = None;
    let mut config_sources = false;
    let mut instruction_sources = false;
    let mut workspace = std::env::current_dir()?;
    let mut journal_path = None;
    let mut memory = false;
    let mut keys_path = None;
    let mut headless = false;
    let mut acp_stdio = false;
    let mut external_agent = None;
    let mut prompt = "Inspect this workspace".to_string();
    let mut log_directory = None;
    let mut no_log = false;
    let mut log_level =
        std::env::var("MAGUMU_LOG").unwrap_or_else(|_| "info".into());
    let mut args = arguments;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--provider" if model_command.is_some() => {
                discovery_provider = Some(args.next().ok_or_else(|| {
                    Error::Configuration("--provider NAME".into())
                })?);
            }
            "--cache" if model_command.is_some() => {
                discovery_cache =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--cache DIRECTORY".into())
                    })?));
            }
            "--trust-component" => trust_components.push(PathBuf::from(
                args.next().ok_or_else(|| {
                    Error::Configuration(
                        "--trust-component 清单.json（明确批准全产品权限）"
                            .into(),
                    )
                })?,
            )),
            "--trust-project" => trust_project = true,
            "--restrict-project" => restrict_project = true,
            "--review-project" => review_project = true,
            "--model" => {
                let value = args.next().ok_or_else(|| {
                    Error::Configuration("--model PROVIDER/MODEL".into())
                })?;
                magumu_agent::model_catalog::split_reference(&value)?;
                requested_model = Some(value);
            }
            "--config-sources" => config_sources = true,
            "--instruction-sources" => instruction_sources = true,
            "--log-dir" => {
                log_directory =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--log-dir path".into())
                    })?))
            }
            "--log-level" => {
                log_level = args.next().ok_or_else(|| {
                    Error::Configuration("--log-level level".into())
                })?
            }
            "--no-log" => no_log = true,
            "--keys" => {
                keys_path =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--keys path".into())
                    })?));
            }
            "--memory" => memory = true,
            "--config" => {
                config_path =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--config path".into())
                    })?))
            }
            "--workspace" => {
                workspace = PathBuf::from(args.next().ok_or_else(|| {
                    Error::Configuration("--workspace path".into())
                })?)
            }
            "--journal" => {
                journal_path =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        Error::Configuration("--journal path".into())
                    })?))
            }
            "--headless" => headless = true,
            "--acp-stdio" => acp_stdio = true,
            "--external-agent" => {
                external_agent = Some(args.next().ok_or_else(|| {
                    Error::Configuration("--external-agent 提供者名称".into())
                })?);
            }
            "--prompt" => {
                prompt = args.next().ok_or_else(|| {
                    Error::Configuration("--prompt text".into())
                })?
            }
            "--help" | "-h" => {
                println!(concat!(
                    "magumu [--config FILE] [--workspace PATH]\n",
                    "[--model PROVIDER/MODEL]（本次启动选择，不改配置）\n",
                    "配置工具：magumu config schema|docs|check（不启动业务）\n",
                    "发布模块：magumu modules list|verify（发现或校验邻接模块）\n",
                    "模型目录：magumu config models import-pi|list|show\n",
                    "旧数据：magumu migrate [--dry-run | --apply] [--project PATH]\n",
                    "模型候选：models list|discover --provider NAME [--config FILE]\n",
                    "[--journal PATH | --memory] [--keys FILE] [--headless]\n",
                    "--acp-stdio：ACP v1独占stdio，无TUI；cwd限制到workspace\n",
                    "--external-agent 名称：明确启动受信外部stdio Agent\n",
                    "[--prompt TEXT] [--trust-project]\n",
                    "--review-project：重新审查；--restrict-project：撤销并保持受限\n",
                    "--trust-component 清单.json：明确持久批准full_product权限\n",
                    "来源：--config-sources · --instruction-sources（查询后退出）\n",
                    "配置：显式 --config > MAGUMU_CONFIG；否则全局与可信项目分层\n",
                    "无模型时保留配置引导；--memory 仅禁用磁盘历史\n",
                    "日志：--log-dir PATH · --log-level LEVEL · --no-log\n",
                    "默认日志位于用户状态目录，--memory 不关闭日志\n",
                    "TUI：F9 命令，Alt+1～4 视图，Ctrl+D 退出"
                ));
                return Ok(());
            }
            _ => {
                return Err(Error::Configuration(format!(
                    "unknown option {arg}"
                )));
            }
        }
    }
    configuration::LaunchSettings {
        memory,
        journal: journal_path.clone(),
        no_log,
        log_directory: log_directory.clone(),
        log_level: log_level.clone(),
    }
    .validate()?;
    let directories = UserDirectories::discover()?;
    let mut bindings =
        sources::load_keymap(keys_path.as_deref(), &directories)?;
    if model_command.is_none() && !memory && journal_path.is_none() {
        sources::migration::require_migration(&directories.state)?;
    }
    if config_path.is_none() && std::env::var_os("MAGUMU_CONFIG").is_none() {
        sources::migration::require_migration(&directories.config)?;
    }
    let mut project = ProjectScope::discover(&workspace, &workspace, false)?;
    let mut review =
        sources::trust::Review::inspect(&project, &directories.state)?;
    if restrict_project && trust_project {
        return Err(Error::Configuration(
            "--restrict-project 与 --trust-project 互斥".into(),
        ));
    }
    let decision = if restrict_project {
        review.revoke()?;
        magumu_tui::project_trust::Decision::Restricted
    } else if trust_project {
        magumu_tui::project_trust::Decision::Once
    } else if review.remembered && !review_project {
        magumu_tui::project_trust::Decision::Remember
    } else if headless
        || acp_stdio
        || model_command.is_some()
        || config_sources
        || instruction_sources
    {
        magumu_tui::project_trust::Decision::Restricted
    } else {
        magumu_tui::project_trust::confirm(
            &project.workspace.display().to_string(),
            &review.changes,
        )?
    };
    trust_project = decision != magumu_tui::project_trust::Decision::Restricted;
    review.bind_persistent(
        decision == magumu_tui::project_trust::Decision::Remember,
    );
    if review_project && !trust_project {
        review.revoke()?;
    }
    project.trusted = trust_project;
    if trust_project {
        review.verify(&project)?;
    }
    let trust_status = match decision {
        magumu_tui::project_trust::Decision::Once => "项目：仅本次信任",
        magumu_tui::project_trust::Decision::Remember => {
            "项目：已审查 worktree"
        }
        magumu_tui::project_trust::Decision::Restricted => "项目：受限",
    };
    eprintln!("{trust_status} · {}", project.workspace.display());
    if trust_project {
        sources::migration::require_migration(&project.root.join(".magumu"))?;
    }
    let selection = ConfigSelection {
        explicit: config_path,
        environment: std::env::var_os("MAGUMU_CONFIG").map(PathBuf::from),
        directories: directories.clone(),
        project: project.root.clone(),
        project_trusted: trust_project,
    };
    let compilation = composition_config::CompilationScope::enter();
    let loaded = sources::load_config(&selection)?;
    if trust_project {
        review.verify(&project)?;
    }
    // 与编辑器导出使用同一Schema；任何业务组件、日志或维护任务启动前完成。
    configuration::discovery::catalog(&loaded.document)?
        .compile()?
        .validate(&loaded.document)
        .map_err(|error| Error::Configuration(error.to_string()))?;
    drop(compilation);
    if config_sources {
        println!(
            "{}",
            sources::service::format_configuration(loaded.inventory())
        );
        if !instruction_sources {
            return Ok(());
        }
    }
    warn_legacy_state(&directories);
    // 来源清单是只读检查入口，保持状态目录与诊断文件未创建。
    let directory = if no_log || instruction_sources {
        None
    } else {
        Some(match log_directory {
            Some(path) => path,
            None => directories.state.join("logs"),
        })
    };
    let diagnostics = Rc::new(logging::Logging::init(directory, &log_level)?);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location() {
            tracing::error!(
                event = "panic",
                file = location.file(),
                line = location.line(),
                "发生 panic；不记录可能包含敏感数据的负载"
            );
        }
        previous(info);
    }));
    tracing::info!(
        event = "app_started",
        pid = std::process::id(),
        headless,
        memory,
        diagnostics_enabled = diagnostics.directory.is_some(),
        "应用启动"
    );
    let application = Application::new();
    let mut mcp_runtime = None;
    let mut lsp_runtime = None;
    // 从这里起即使装配或前台运行失败，也必须走下面的 Application 关闭路径
    let result = async {
        application
            .start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let configuration =
            configuration::install(&application, &loaded.document).await?;
        let document_settings = configuration.documents().await?;
        let reader =
            sources::reader::Reader::install(&application, document_settings)
                .await?;
        if let Some(reader) = &reader {
            reader.validate_roles(&loaded).await?;
        }
        let instructions = InstructionStore::open_async(
            InstructionLoader {
                global: directories.config.clone(),
                project: project.clone(),
            },
            reader.clone(),
        )
        .await?;
        if instruction_sources {
            println!(
                "{}",
                sources::service::format_instructions(
                    instructions.snapshot().inventory()
                )
            );
            return Ok(());
        }
        diagnostics.install(&application).await?;
        application
            .start()
            .await
            .map_err(|e| Error::Protocol(e.to_string()))?;
        let model_prompts = sources::model_prompts::ModelPrompts::new(
            directories.config.clone(),
            project.clone(),
            &loaded,
        )?;
        let instructions = instructions.with_model_prompts(model_prompts);
        sources::service::install(
            &application,
            instructions.clone(),
            loaded.inventory(),
        )
        .await?;
        bindings = bindings.with_clipboard(configuration.clipboard().await?);
        bindings = bindings
            .with_external_editor(configuration.external_editor().await?)?;
        let project_settings = selection.explicit.is_none()
            && selection.environment.is_none()
            && loaded.winners.get("/skills/paths").is_some_and(|path| {
                loaded.sources.iter().any(|source| {
                    &source.path == path && source.trusted_root == project.root
                })
            });
        let skills = sources::skills::SkillCatalog::open_async(
            directories.config.clone(),
            project.clone(),
            configuration.skills().await?,
            project_settings,
            reader.clone(),
        )
        .await?;
        sources::skills::service::install(&application, skills).await?;
        let prompts = sources::prompts::Catalog::open_async(
            directories.config.clone(),
            project.clone(),
            reader,
        )
        .await?;
        sources::prompts::service::install(&application, prompts).await?;
        let localization = configuration.localization().await?;
        sources::context::install_with_runtime(
            &application,
            localization.language.as_str().into(),
        )
        .await?;
        let localized_resources =
            sources::localization::load(&loaded, &localization)?;
        let mut config = configuration.bootstrap(loaded.config).await?;
        config.agent.runtime_time.get_or_insert(runtime_time);
        config.validate()?;
        if external_agent.is_some() && requested_model.is_some() {
            return Err(Error::Configuration(
                "外部Agent的模型由其会话管理，不能使用--model".into(),
            ));
        }
        let external_configurations = config.external_agents.clone();
        let theme = config.theme.clone();
        let images = configuration.images().await?;
        let terminal = configuration.terminal().await?;
        // 必须先登记脱敏，再允许 Provider 创建传输或候选工厂输出诊断
        diagnostics.protect_model_credentials(&config)?;
        let mut models: Models = BTreeMap::new();
        let capabilities = magumu_agent::capability::Directory::with_external(
            &config.capabilities,
            &config.external_capabilities,
        )?;
        magumu_agent::capability::service::install(
            &application,
            capabilities.clone(),
        )
        .await?;
        let tools = Tools::in_application(application.clone())
            .with_capabilities(capabilities);
        let manager =
            components::Manager::install(application.clone(), tools.clone())
                .await?;
        manager
            .install_official_component(
                "magumu_vcs_module",
                "official-vcs",
                composition_compat::Value::Record {
                    type_name: "vcs.process_provider.inputs/v1".into(),
                    fields: Default::default(),
                },
                magumu_agent::vcs::Directory::contract(),
                false,
            )
            .await?;
        manager.set_configuration(&loaded.document)?;
        manager
            .set_trust_file(directories.state.join("component-trust.json"))?;
        for path in &trust_components {
            manager.approve_full_product(path).await?;
        }
        manager.protect_credentials_with(diagnostics.credential_protector());
        magumu_agent::network_audit::install_with_secrets(
            &application,
            config.network_audit.clone(),
            Some(directories.state.join("network-audit")),
            diagnostics.secret_registry(),
        )
        .await?;
        magumu_agent::components::adapter::install_builtin(&application)
            .await?;
        manager.install_prerequisites(&config.components).await?;
        models.extend(
            magumu_agent::components::providers::install(
                &application,
                &config.providers,
            )
            .await?,
        );
        let model = requested_model.clone().unwrap_or_default();
        let discovery_directory = discovery_cache
            .clone()
            .unwrap_or_else(|| directories.cache.join("model-discovery"));
        if let Some(command) = &model_command {
            let text = magumu::model_discovery::execute(
                &application,
                &config.providers,
                &discovery_directory,
                command,
                discovery_provider.as_deref(),
            )
            .await?;
            print!("{text}");
            return Ok(());
        }
        let discovery_providers = config.providers.clone();
        if journal_path.is_none() && !memory {
            let root = workspace_root(&workspace)?;
            let hash = root
                .to_string_lossy()
                .bytes()
                .fold(0xcbf29ce484222325_u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
                });
            directories.create_state()?;
            journal_path =
                Some(directories.state.join(format!("{hash:016x}.jsonl")));
        }
        let (journal, snapshot) = if let Some(path) = journal_path {
            Journal::open(&path)?
        } else {
            (Journal::memory(), Snapshot::default())
        };
        let _registrations = tools.builtins()?;
        if trust_project {
            lsp_runtime = Some(magumu_agent::lsp::install(
                &application,
                &tools,
                config.lsp.clone(),
                true,
            )?);
        } else if !config.lsp.servers.is_empty() {
            tracing::info!(
                event = "lsp_waiting_for_project_trust",
                servers = config.lsp.servers.len(),
                "LSP待项目信任批准；服务器装配已暂缓"
            );
        }
        let mcp_settings = configuration.mcp().await?;
        // 可选实现按发布清单启用；显式服务器配置仍要求对应构件。
        let mcp_available = match magumu::distribution::Installation::current()
        {
            Ok(installation) => {
                !mcp_settings.servers.is_empty()
                    || installation
                        .module_names()
                        .any(|name| name == "magumu_mcp_module")
            }
            Err(magumu::distribution::Error::NotInstalled(_)) => {
                !mcp_settings.servers.is_empty()
            }
            Err(error) => return Err(Error::Configuration(error.to_string())),
        };
        if mcp_available {
            mcp_runtime = Some(
                magumu::mcp::install(&application, tools.clone(), mcp_settings)
                    .await?,
            );
        }
        let default_role = config.default_role()?.name.clone();
        let default_workspace = workspace.clone();
        let manifests = config.components.clone();
        let provider_definitions = config.providers.clone();
        let knowledge =
            magumu::knowledge::open(&directories, &workspace, memory)?;
        let background_config = config.knowledge_settings();
        let client = start_with_knowledge(
            application.clone(),
            config.agent,
            models,
            tools,
            journal,
            snapshot,
            knowledge.clone(),
        )?;
        // 模型与协调器就绪后才启动维护；默认关闭的配置不会产生后台请求
        let background = magumu_agent::knowledge::KnowledgeBackground::start(
            knowledge.clone(),
            client.clone(),
            background_config,
            workspace.clone(),
        )
        .await?;
        let mut snapshot = client.snapshot().await?;
        let acp_module = if acp_stdio || !external_configurations.is_empty() {
            Some(magumu::acp_module::official()?)
        } else {
            None
        };
        if let Some(module) = &acp_module {
            magumu_acp::backend::install_with_module(
                &application,
                &external_configurations,
                module.clone(),
            )
            .await?;
        } else {
            magumu_acp::backend::install(
                &application,
                &external_configurations,
            )
            .await?;
        }
        manager.set_client(client.clone(), &provider_definitions);
        if let Some(source) = loaded.winners.get("/providers") {
            manager.set_provider_source(source);
        }
        manager
            .install_many(
                manifests
                    .iter()
                    .filter(|module| {
                        !module.is_ui() && !manager.is_loaded(&module.name)
                    })
                    .cloned()
                    .collect(),
            )
            .await?;
        // 候选模型全部发布后再解析恢复身份，准备中的组件不会被判成缺失。
        for agent in snapshot.agents.values() {
            if agent.backend.is_some() {
                continue;
            }
            match client
                .command(Command::ChangeModel {
                    agent: agent.id,
                    model: agent.model.clone(),
                })
                .await
            {
                Ok(_) | Err(Error::NoAvailableModel) => {}
                Err(error) => return Err(error),
            }
        }
        snapshot = client.snapshot().await?;
        let mut launch_agent = None;
        if let Some(backend) = external_agent {
            launch_agent = Some(
                client
                    .command(Command::CreateExternalAgent {
                        name: "ACP".into(),
                        role: default_role.clone(),
                        backend,
                        workspace: default_workspace.clone(),
                    })
                    .await?,
            );
            snapshot = client.snapshot().await?;
        }
        if snapshot.agents.is_empty() && !acp_stdio {
            client
                .command(Command::CreateAgent {
                    name: "Builder".into(),
                    role: default_role.clone(),
                    model,
                    workspace,
                })
                .await?;
            snapshot = client.snapshot().await?;
        }
        let outcome = async {
            if acp_stdio {
                magumu_acp::component::run_with_module(
                    client.clone(),
                    default_workspace.clone(),
                    default_role.clone(),
                    requested_model.clone().unwrap_or_default(),
                    acp_module
                        .clone()
                        .ok_or_else(|| Error::Configuration("ACP官方模块尚未由宿主登记".into()))?,
                )
                .await
            } else if headless {
                let agent = launch_agent.unwrap_or_else(|| *snapshot.agents.keys().next().unwrap());
                let task = client
                    .command(Command::SendMessage {
                        agent,
                        text: prompt,
                        blocks: vec![],
                    })
                    .await?;
                let mut events = client.subscribe();
                tokio::time::timeout(Duration::from_secs(120), async {
                    loop {
                        let snapshot = client.snapshot().await?;
                        let execution = snapshot.execution(task).ok_or(Error::Interrupted)?;
                        let state = &execution.state;
                        if matches!(
                            state,
                            TaskState::Completed
                                | TaskState::Failed
                                | TaskState::Cancelled
                                | TaskState::Interrupted
                        ) {
                            println!("{}", serde_json::to_string_pretty(&snapshot.turns[&task])?);
                            return if *state == TaskState::Completed {
                                Ok::<_, Error>(())
                            } else {
                                Err(execution.error.clone().unwrap_or(Error::Interrupted))
                            };
                        }
                        if *state == TaskState::AwaitingInput {
                            return Err(Error::PermissionDenied(
                            "headless mode requires explicit interactive authorization; run TUI"
                                .into(),
                        ));
                        }
                        let _ = events.recv().await;
                    }
                })
                .await
                .map_err(|_| Error::Model("headless timeout".into()))
                .and_then(|r| r)
            } else {
                let setup_application = application.clone();
                let skill_client = client.clone();
                // 官方提供者与命令在首个业务输入前固定，避免首轮正文准备
                // 与主题/语法/展示器发布竞争；所有代码仍经 Manager 装配。
                magumu_tui::run_with_setup(client.clone(), bindings, move |ui| async move {
                    ui.configure_default_role(default_role)?;
                    ui.configure_images(images)?;
                    ui.configure_terminal(terminal).await?;
                    ui.configure_localization(localization.language, localized_resources)?;
                    ui.configure_project_trust(trust_status.into());
                    let started = std::time::Instant::now();
                    let parent = ui.owner_context();
                    manager.set_ui(parent.clone());
                    manager.install_official_ui(&manifests).await?;
                    record_ui_setup_stage("official_modules", started);
                    manager
                        .install_many(
                            manifests
                                .into_iter()
                                .filter(ComponentConfig::is_ui)
                                .collect(),
                        )
                        .await?;
                    manager.install_commands(&parent).await?;
                    record_ui_setup_stage("component_commands", started);
                    sources::commands::install(&setup_application, &parent).await?;
                    if mcp_available {
                        magumu::mcp::commands::install(
                            &setup_application,
                            &parent,
                            skill_client.clone(),
                        )
                        .await?;
                    }
                    sources::prompts::commands::install(
                        &setup_application,
                        &parent,
                        skill_client.clone(),
                    )
                    .await?;
                    sources::skills::commands::install(&setup_application, &parent, skill_client)
                        .await?;
                    record_ui_setup_stage("input_commands", started);
                    magumu::model_discovery::commands::install(
                        &setup_application,
                        &parent,
                        discovery_providers,
                        discovery_directory,
                    )
                    .await?;
                    magumu::knowledge::commands::install(&setup_application, &parent, knowledge)
                        .await?;
                    record_ui_setup_stage("model_commands", started);
                    let result = presentation::configure(&ui, theme).await;
                    record_ui_setup_stage("presentation", started);
                    result
                })
                .await
            }
        }
        .await;
        outcome.and(background.shutdown().await)
    };
    let result = if trust_project {
        tokio::select! {
            result = result => result,
            error = review.changed(&project) => Err(error),
        }
    } else {
        result.await
    };
    // MCP 的长请求先排空，再冻结 Application 的依赖图。
    let lsp_cleanup = match lsp_runtime {
        Some(runtime) => runtime.close().await,
        None => Ok(()),
    };
    let mcp_cleanup = match mcp_runtime {
        Some(runtime) => runtime.close().await,
        None => Ok(()),
    };
    let cleanup = application
        .shutdown()
        .await
        .map_err(|e| Error::Protocol(e.to_string()));
    let result = result.and(lsp_cleanup).and(mcp_cleanup).and(cleanup);
    match &result {
        Ok(()) => tracing::info!(event = "app_stopped", "应用正常退出"),
        Err(error) => tracing::error!(
            event = "app_failed",
            error_kind = error.kind(),
            "应用退出时存在错误；完整业务错误见 Journal 或界面"
        ),
    }
    drop(diagnostics);
    if result.is_ok()
        && decision == magumu_tui::project_trust::Decision::Remember
    {
        review.remember(&project)?;
    }
    result
}
fn warn_legacy_state(directories: &UserDirectories) {
    let previous = std::env::var_os("XDG_STATE_HOME")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|p| PathBuf::from(p).join(".local/state"))
        })
        .map(|p| p.join("magumu"));
    if let Some(path) = previous.and_then(|p| directories.legacy_state(&p)) {
        eprintln!(
            "发现旧状态目录 {}；未移动历史，请用 --journal 显式打开旧会话",
            path.display()
        );
    }
}
