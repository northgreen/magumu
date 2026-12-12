//! 可执行组合根：解析 CLI，冻结可信来源，再装配同一 Application
//!
//! 主域承载UI及协调权威，固定工作域与有界计算池复用同一应用生命周期
//! 无界面等待和 TUI 共用关闭路径，诊断守卫最后释放，早于 main 的 process::exit
use composition_compat::ExportObject;
use magumu::configuration;
use magumu::configuration::{ComponentConfig, Config};
use magumu::sources::{
    self, ConfigSelection, InstructionLoader, InstructionStore, ProjectScope,
    UserDirectories,
};
use magumu_context::InstructionSnapshotExt;
use magumu_run_controller::*;
use magumu_session_api::Client;
mod components;
mod logging;
mod presentation;
mod project_trust;
mod startup_timing;
use magumu_tui::project_trust::Decision;
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, time::Duration};

/// `--trust-component` 缺失清单路径时的固定用法错误
const TRUST_COMPONENT_USAGE: &str =
    "--trust-component 清单.json（明确批准全产品权限）";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let _installation_lease = match runtime_lease() {
        Ok(lease) => lease,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let local = tokio::task::LocalSet::new();
    let result = local.run_until(run()).await;
    // 所有权根释放后才收齐退役线程；错误出口保留原始业务错误。
    drop(local);
    let retired = composition_native::NativeLibrary::finish_retired()
        .await
        .map_err(|error| Error::Protocol(error.to_string()));
    let result = result.and(retired);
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

/// CLI 解析结果：早退或携带完整启动选项
enum Entry {
    /// 子命令或帮助已处理，进程应正常退出
    Handled,
    /// 继续装配并携带解析后的选项
    Run(Box<Cli>),
}

/// 一次启动的全部命令行选项，默认值与旧入口一致
struct Cli {
    model_command: Option<String>,
    discovery_provider: Option<String>,
    discovery_cache: Option<PathBuf>,
    config_path: Option<PathBuf>,
    trust_project: bool,
    restrict_project: bool,
    review_project: bool,
    trust_components: Vec<PathBuf>,
    requested_model: Option<String>,
    config_sources: bool,
    instruction_sources: bool,
    workspace: PathBuf,
    journal_path: Option<PathBuf>,
    memory: bool,
    keys_path: Option<PathBuf>,
    headless: bool,
    acp_stdio: bool,
    external_agent: Option<String>,
    prompt: String,
    log_directory: Option<PathBuf>,
    no_log: bool,
    log_level: String,
}

impl Cli {
    /// 依次处理零业务子命令，再解析剩余启动选项
    async fn parse() -> Result<Entry> {
        let first = std::env::args().nth(1);
        match first.as_deref() {
            Some("migrate") => {
                sources::migration::command(std::env::args().skip(2))?;
                return Ok(Entry::Handled);
            }
            Some("config") => {
                configuration::command(std::env::args().skip(2))?;
                return Ok(Entry::Handled);
            }
            Some("modules") => {
                magumu::distribution::command(std::env::args().skip(2)).await?;
                return Ok(Entry::Handled);
            }
            _ => {}
        }
        let mut arguments = std::env::args().skip(1);
        let model_command =
            parse_model_command(first.as_deref(), &mut arguments)?;
        match Parser::new(arguments, model_command)?.parse()? {
            Some(cli) => Ok(Entry::Run(Box::new(cli))),
            None => Ok(Entry::Handled),
        }
    }

    /// 在创建目录或日志前校验互斥的启动设置
    fn validate(&self) -> Result<()> {
        configuration::LaunchSettings {
            memory: self.memory,
            journal: self.journal_path.clone(),
            no_log: self.no_log,
            log_directory: self.log_directory.clone(),
            log_level: self.log_level.clone(),
        }
        .validate()
    }
}

/// 解析 models 子命令；非 models 起点返回 None
fn parse_model_command(
    first: Option<&str>,
    arguments: &mut impl Iterator<Item = String>,
) -> Result<Option<String>> {
    if first != Some("models") {
        return Ok(None);
    }
    arguments.next();
    let command = arguments.next().unwrap_or_else(|| "list".into());
    if !matches!(command.as_str(), "list" | "discover") {
        return Err(Error::Configuration(
            "models list|discover --provider NAME".into(),
        ));
    }
    Ok(Some(command))
}

/// 单个参数的分派结果
#[derive(Clone, Copy, PartialEq, Eq)]
enum ParsedOption {
    /// 已消费并写入选项
    Parsed,
    /// 已打印帮助
    Help,
    /// 不属于当前参数组
    Ignored,
}

/// 持有剩余参数和默认选项的解析器
struct Parser {
    args: std::iter::Skip<std::env::Args>,
    cli: Cli,
}

impl Parser {
    /// 创建带默认选项的解析器；workspace 在读取参数前固定
    fn new(
        args: std::iter::Skip<std::env::Args>,
        model_command: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            args,
            cli: Cli {
                model_command,
                discovery_provider: None,
                discovery_cache: None,
                config_path: None,
                trust_project: false,
                restrict_project: false,
                review_project: false,
                trust_components: Vec::new(),
                requested_model: None,
                config_sources: false,
                instruction_sources: false,
                workspace: std::env::current_dir()?,
                journal_path: None,
                memory: false,
                keys_path: None,
                headless: false,
                acp_stdio: false,
                external_agent: None,
                prompt: "Inspect this workspace".to_string(),
                log_directory: None,
                no_log: false,
                log_level: std::env::var("MAGUMU_LOG")
                    .unwrap_or_else(|_| "info".into()),
            },
        })
    }

    /// 逐项解析参数；None 表示 --help 已打印
    fn parse(mut self) -> Result<Option<Cli>> {
        while let Some(arg) = self.args.next() {
            match self.option(&arg)? {
                ParsedOption::Parsed => {}
                ParsedOption::Help => return Ok(None),
                ParsedOption::Ignored => {
                    return Err(Error::Configuration(format!(
                        "unknown option {arg}"
                    )));
                }
            }
        }
        Ok(Some(self.cli))
    }

    /// 按参数组分派；未知参数保持原始错误文本
    fn option(&mut self, arg: &str) -> Result<ParsedOption> {
        let parsed = self.discovery_option(arg)?;
        if parsed != ParsedOption::Ignored {
            return Ok(parsed);
        }
        let parsed = self.trust_option(arg)?;
        if parsed != ParsedOption::Ignored {
            return Ok(parsed);
        }
        self.launch_option(arg)
    }

    /// 解析模型候选专属的 --provider/--cache
    fn discovery_option(&mut self, arg: &str) -> Result<ParsedOption> {
        match arg {
            "--provider" if self.cli.model_command.is_some() => {
                self.cli.discovery_provider =
                    Some(option_value(&mut self.args, "--provider NAME")?);
            }
            "--cache" if self.cli.model_command.is_some() => {
                self.cli.discovery_cache = Some(PathBuf::from(option_value(
                    &mut self.args,
                    "--cache DIRECTORY",
                )?));
            }
            _ => return Ok(ParsedOption::Ignored),
        }
        Ok(ParsedOption::Parsed)
    }

    /// 解析项目与组件信任选项
    fn trust_option(&mut self, arg: &str) -> Result<ParsedOption> {
        match arg {
            "--trust-component" => {
                self.cli.trust_components.push(PathBuf::from(option_value(
                    &mut self.args,
                    TRUST_COMPONENT_USAGE,
                )?));
            }
            "--trust-project" => self.cli.trust_project = true,
            "--restrict-project" => self.cli.restrict_project = true,
            "--review-project" => self.cli.review_project = true,
            _ => return Ok(ParsedOption::Ignored),
        }
        Ok(ParsedOption::Parsed)
    }

    /// 解析模型、日志、路径与运行模式等启动选项
    fn launch_option(&mut self, arg: &str) -> Result<ParsedOption> {
        match arg {
            "--model" => {
                let value =
                    option_value(&mut self.args, "--model PROVIDER/MODEL")?;
                magumu_run_controller::model_catalog::split_reference(&value)?;
                self.cli.requested_model = Some(value);
            }
            "--config-sources" => self.cli.config_sources = true,
            "--instruction-sources" => self.cli.instruction_sources = true,
            "--log-dir" => {
                self.cli.log_directory = Some(PathBuf::from(option_value(
                    &mut self.args,
                    "--log-dir path",
                )?));
            }
            "--log-level" => {
                self.cli.log_level =
                    option_value(&mut self.args, "--log-level level")?;
            }
            "--no-log" => self.cli.no_log = true,
            "--keys" => {
                self.cli.keys_path = Some(PathBuf::from(option_value(
                    &mut self.args,
                    "--keys path",
                )?));
            }
            "--memory" => self.cli.memory = true,
            "--config" => {
                self.cli.config_path = Some(PathBuf::from(option_value(
                    &mut self.args,
                    "--config path",
                )?));
            }
            "--workspace" => {
                self.cli.workspace = PathBuf::from(option_value(
                    &mut self.args,
                    "--workspace path",
                )?);
            }
            "--journal" => {
                self.cli.journal_path = Some(PathBuf::from(option_value(
                    &mut self.args,
                    "--journal path",
                )?));
            }
            "--headless" => self.cli.headless = true,
            "--acp-stdio" => self.cli.acp_stdio = true,
            "--external-agent" => {
                self.cli.external_agent = Some(option_value(
                    &mut self.args,
                    "--external-agent 提供者名称",
                )?);
            }
            "--prompt" => {
                self.cli.prompt =
                    option_value(&mut self.args, "--prompt text")?;
            }
            "--help" | "-h" => {
                print_help();
                return Ok(ParsedOption::Help);
            }
            _ => return Ok(ParsedOption::Ignored),
        }
        Ok(ParsedOption::Parsed)
    }
}

/// 读取选项后的必填值；缺失时返回调用方约定的用法错误
fn option_value(
    args: &mut impl Iterator<Item = String>,
    usage: &'static str,
) -> Result<String> {
    args.next()
        .ok_or_else(|| Error::Configuration(usage.into()))
}

/// 打印 `--help` 文本；内容逐字节保持旧入口
fn print_help() {
    println!(concat!(
        "magumu [--config FILE] [--workspace PATH]\n",
        "[--model PROVIDER/MODEL]（本次启动选择，不改配置）\n",
        "配置工具：magumu config schema|docs|check（不启动业务）\n",
        "发布模块：magumu modules list|verify（发现或校验邻接模块）\n",
        "模型目录：magumu config models import-pi|list|show\n",
        "旧数据：magumu migrate [--dry-run | --apply] ",
        "[--project PATH]\n",
        "模型候选：models list|discover --provider NAME ",
        "[--config FILE]\n",
        "[--journal PATH | --memory] [--keys FILE] [--headless]\n",
        "--acp-stdio：ACP v1独占stdio，无TUI；cwd限制到workspace\n",
        "--external-agent 名称：明确启动受信外部stdio Agent\n",
        "[--prompt TEXT] [--trust-project]\n",
        "--review-project：重新审查；",
        "--restrict-project：撤销并保持受限\n",
        "--trust-component 清单.json：",
        "明确持久批准full_product权限\n",
        "来源：--config-sources · ",
        "--instruction-sources（查询后退出）\n",
        "配置：显式 --config > MAGUMU_CONFIG；",
        "否则全局与可信项目分层\n",
        "无模型时保留配置引导；--memory 仅禁用磁盘历史\n",
        "日志：--log-dir PATH · --log-level LEVEL · --no-log\n",
        "默认日志位于用户状态目录，--memory 不关闭日志\n",
        "TUI：F9 命令，Alt+1～4 视图，Ctrl+D 退出"
    ));
}

/// 装配前的用户目录、项目信任与冻结配置
struct Startup {
    timings: startup_timing::StartupTiming,
    compilation:
        std::cell::RefCell<Option<composition_config::StartupCompilationScope>>,
    directories: UserDirectories,
    bindings: magumu_tui::Bindings,
    project: ProjectScope,
    review: sources::trust::Review,
    decision: Decision,
    review_pending: bool,
    project_activated: std::cell::Cell<bool>,
    trust_project: bool,
    trust_status: &'static str,
    selection: ConfigSelection,
    loaded: sources::ConfigSnapshot,
}

impl Startup {
    /// 冻结目录、Keymap、项目审查与配置；None 表示来源查询已完成
    fn prepare(cli: &Cli) -> Result<Option<Self>> {
        let directories = UserDirectories::discover()?;
        let bindings =
            sources::load_keymap(cli.keys_path.as_deref(), &directories)?;
        if cli.model_command.is_none()
            && !cli.memory
            && cli.journal_path.is_none()
        {
            sources::migration::require_migration(&directories.state)?;
        }
        if cli.config_path.is_none()
            && std::env::var_os("MAGUMU_CONFIG").is_none()
        {
            sources::migration::require_migration(&directories.config)?;
        }
        let mut project =
            ProjectScope::discover(&cli.workspace, &cli.workspace, false)?;
        let mut review =
            sources::trust::Review::inspect(&project, &directories.state)?;
        if cli.restrict_project && cli.trust_project {
            return Err(Error::Configuration(
                "--restrict-project 与 --trust-project 互斥".into(),
            ));
        }
        let review_pending = !cli.restrict_project
            && !cli.trust_project
            && (!review.remembered || cli.review_project)
            && !cli.headless
            && !cli.acp_stdio
            && cli.model_command.is_none()
            && !cli.config_sources
            && !cli.instruction_sources;
        let decision = if cli.restrict_project {
            review.revoke()?;
            Decision::Restricted
        } else if cli.trust_project {
            Decision::Once
        } else if review.remembered && !cli.review_project {
            Decision::Remember
        } else {
            Decision::Restricted
        };
        let timings = startup_timing::StartupTiming::new();
        let trust_project = decision != Decision::Restricted;
        review.bind_persistent(decision == Decision::Remember);
        if cli.review_project && !trust_project {
            review.revoke()?;
        }
        project.trusted = trust_project;
        if trust_project {
            review.verify(&project)?;
        }
        let trust_status = match decision {
            Decision::Once => "项目：仅本次信任",
            Decision::Remember => "项目：已审查 worktree",
            Decision::Restricted => "项目：受限",
        };
        eprintln!("{trust_status} · {}", project.workspace.display());
        if trust_project {
            sources::migration::require_migration(
                &project.root.join(".magumu"),
            )?;
        }
        let selection = ConfigSelection {
            explicit: cli.config_path.clone(),
            environment: std::env::var_os("MAGUMU_CONFIG").map(PathBuf::from),
            directories: directories.clone(),
            project: project.root.clone(),
            project_trusted: trust_project,
        };
        let compilation = composition_config::CompilationScope::enter();
        let startup_compilation =
            composition_config::StartupCompilationScope::enter();
        timings.record("trust.sources_verified");
        let loaded = sources::load_config(&selection)?;
        timings.record("configuration.sources_loaded");
        if trust_project {
            review.verify(&project)?;
        }
        // 与编辑器导出使用同一Schema；任何业务组件、日志或维护任务
        // 启动前完成。
        configuration::discovery::catalog(&loaded.document)?
            .compile()?
            .validate(&loaded.document)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        timings.record("configuration.catalog_validated");
        drop(compilation);
        if cli.config_sources {
            println!(
                "{}",
                sources::service::format_configuration(loaded.inventory())
            );
            if !cli.instruction_sources {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            timings,
            compilation: std::cell::RefCell::new(Some(startup_compilation)),
            directories,
            bindings,
            project,
            review,
            decision,
            review_pending,
            project_activated: std::cell::Cell::new(false),
            trust_project,
            trust_status,
            selection,
            loaded,
        }))
    }

    /// 初始化诊断日志与 panic 钩子；守卫覆盖整个应用关闭
    fn init_diagnostics(&self, cli: &Cli) -> Result<Rc<logging::Logging>> {
        warn_legacy_state(&self.directories);
        // 来源清单是只读检查入口，保持状态目录与诊断文件未创建。
        let directory = if cli.no_log || cli.instruction_sources {
            None
        } else {
            Some(match &cli.log_directory {
                Some(path) => path.clone(),
                None => self.directories.state.join("logs"),
            })
        };
        let diagnostics =
            Rc::new(logging::Logging::init(directory, &cli.log_level)?);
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
            headless = cli.headless,
            memory = cli.memory,
            diagnostics_enabled = diagnostics.directory.is_some(),
            "应用启动"
        );
        self.timings.diagnostics_ready();
        self.timings.record("diagnostics.ready");
        Ok(diagnostics)
    }
}

/// 能力、组件与 Provider 装配结果
struct Tooling {
    models: Models,
    manager: Rc<components::Manager>,
    tools: Tools,
    discovery_directory: PathBuf,
}

/// 工具、组件与模型 Provider 装配后的运行时配置
struct ToolRuntime {
    config: Config,
    models: Models,
    manager: Rc<components::Manager>,
    tools: Tools,
    theme: magumu_tui::configuration::theme::ThemeConfig,
    images: magumu_tui::configuration::ImageSettings,
    terminal: magumu_tui::embedded_terminal::Settings,
    bindings: magumu_tui::Bindings,
    localization: magumu_i18n::Settings,
    localized_resources: Vec<magumu_tui::localization::Registration>,
    mcp_settings: magumu_mcp_protocol::Settings,
    configuration_guard: Box<dyn std::any::Any>,
    discovery_directory: PathBuf,
}

/// 前台分支需要的已装配状态；工具注册守卫保持到前台结束
struct Running {
    runtime: ActorClient,
    client: Client,
    background: magumu_run_controller::knowledge::KnowledgeBackground,
    snapshot: Snapshot,
    manager: Rc<components::Manager>,
    theme: magumu_tui::configuration::theme::ThemeConfig,
    images: magumu_tui::configuration::ImageSettings,
    terminal: magumu_tui::embedded_terminal::Settings,
    bindings: magumu_tui::Bindings,
    localization: magumu_i18n::Settings,
    localized_resources: Vec<magumu_tui::localization::Registration>,
    manifests: Vec<ComponentConfig>,
    discovery_providers: Vec<ProviderConfig>,
    discovery_directory: PathBuf,
    knowledge: magumu_run_controller::knowledge::KnowledgeRuntime,
    mcp_available: bool,
    acp_module: Option<magumu_acp::ModuleLocation>,
    launch_agent: Option<Id>,
    default_role: String,
    default_workspace: PathBuf,
    configuration_guard: Box<dyn std::any::Any>,
    tool_registrations: Vec<Registration>,
}

/// 装配前的配置错误直接返回；启动后的结果与 Application 关闭结果一起检查
async fn run() -> Result<()> {
    let runtime_time = std::time::SystemTime::now();
    let cli = match Cli::parse().await? {
        Entry::Handled => return Ok(()),
        Entry::Run(cli) => *cli,
    };
    cli.validate()?;
    let mut startup = match Startup::prepare(&cli)? {
        Some(startup) => startup,
        None => return Ok(()),
    };
    let diagnostics = startup.init_diagnostics(&cli)?;
    let application = Application::new();
    let mut lsp_runtime = None;
    let mut mcp_runtime = None;
    // 从这里起即使装配或前台运行失败，也必须走下面的关闭路径
    let result = if startup.review_pending {
        project_trust::run(
            &application,
            &cli,
            &mut startup,
            &diagnostics,
            runtime_time,
            &mut lsp_runtime,
            &mut mcp_runtime,
        )
        .await
    } else {
        async {
            let tool = match install_runtime(
                &application,
                &cli,
                &startup,
                &diagnostics,
                runtime_time,
            )
            .await?
            {
                Some(tool) => tool,
                None => return Ok(()),
            };
            let running = install_agent_runtime(
                &application,
                &cli,
                &startup,
                tool,
                &mut lsp_runtime,
                &mut mcp_runtime,
            )
            .await?;
            if cli.headless || cli.acp_stdio {
                project_trust::commit_activation(&startup)?;
            }
            run_frontend(&application, &cli, &startup, running).await
        }
        .await
    };
    shutdown_application(
        application,
        lsp_runtime,
        mcp_runtime,
        diagnostics,
        result,
        &startup,
    )
    .await
}

/// 启动首个 Application 并装配来源、工具、组件与 Provider
async fn install_runtime(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    diagnostics: &Rc<logging::Logging>,
    runtime_time: std::time::SystemTime,
) -> Result<Option<ToolRuntime>> {
    application
        .start()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    startup.timings.record("application.started");
    let configuration =
        configuration::install(application, &startup.loaded.document).await?;
    startup.timings.record("configuration.registered");
    let document_settings = configuration.documents().await?;
    let Some((reader, instructions)) = install_instruction_sources(
        application,
        cli,
        startup,
        diagnostics,
        document_settings,
    )
    .await?
    else {
        return Ok(None);
    };
    startup.timings.record("instructions.installed");
    let model_prompts = sources::model_prompts::ModelPrompts::new(
        startup.directories.config.clone(),
        startup.project.clone(),
        &startup.loaded,
    )?;
    let instructions = instructions.with_model_prompts(model_prompts);
    sources::service::install(
        application,
        instructions.clone(),
        startup.loaded.inventory(),
    )
    .await?;
    let mut bindings = startup.bindings.clone();
    bindings = bindings.with_clipboard(configuration.clipboard().await?);
    bindings =
        bindings.with_notifications(configuration.notifications().await?);
    bindings = bindings
        .with_external_editor(configuration.external_editor().await?)?;
    let project_settings =
        startup.selection.explicit.is_none()
            && startup.selection.environment.is_none()
            && startup.loaded.winners.get("/skills/paths").is_some_and(
                |path| {
                    startup.loaded.sources.iter().any(|source| {
                        &source.path == path
                            && source.trusted_root == startup.project.root
                    })
                },
            );
    let skills = sources::skills::SkillCatalog::open_async(
        startup.directories.config.clone(),
        startup.project.clone(),
        configuration.skills().await?,
        project_settings,
        reader.clone(),
    )
    .await?;
    sources::skills::service::install(application, skills).await?;
    let prompts = sources::prompts::Catalog::open_async(
        startup.directories.config.clone(),
        startup.project.clone(),
        reader,
    )
    .await?;
    sources::prompts::service::install(application, prompts).await?;
    startup.timings.record("skills_and_prompts.installed");
    let localization = configuration.localization().await?;
    sources::context::install_with_runtime(
        application,
        localization.language.as_str().into(),
    )
    .await?;
    let localized_resources =
        sources::localization::load(&startup.loaded, &localization)?;
    let mut config = configuration
        .bootstrap(startup.loaded.config.clone())
        .await?;
    // 值仍逐次验证；配置Reader就绪后释放跨线程编译批次的缓存强引用。
    drop(startup.compilation.borrow_mut().take());
    startup.timings.record("configuration.bootstrapped");
    config.agent.runtime_time.get_or_insert(runtime_time);
    config.validate()?;
    application
        .configure_execution(config.execution.clone())
        .await
        .map_err(|error| Error::Configuration(error.to_string()))?;
    if cli.external_agent.is_some() && cli.requested_model.is_some() {
        return Err(Error::Configuration(
            "外部Agent的模型由其会话管理，不能使用--model".into(),
        ));
    }
    let theme = config.theme.clone();
    let images = configuration.images().await?;
    let terminal = configuration.terminal().await?;
    // 必须先登记脱敏，再允许 Provider 创建传输或候选工厂输出诊断
    diagnostics.protect_model_credentials(&config)?;
    let tooling =
        match install_tooling(application, cli, startup, diagnostics, &config)
            .await?
        {
            Some(tooling) => tooling,
            None => return Ok(None),
        };
    startup.timings.record("tooling_and_providers.installed");
    let mcp_settings = configuration.mcp().await?;
    Ok(Some(ToolRuntime {
        config,
        models: tooling.models,
        manager: tooling.manager,
        tools: tooling.tools,
        theme,
        images,
        terminal,
        bindings,
        localization,
        localized_resources,
        mcp_settings,
        configuration_guard: Box::new(configuration),
        discovery_directory: tooling.discovery_directory,
    }))
}

/// 安装文档 Reader、指令存储与诊断，并完成第二次 Application 启动
async fn install_instruction_sources(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    diagnostics: &Rc<logging::Logging>,
    settings: magumu_document_reader::Settings,
) -> Result<Option<(Option<sources::reader::Reader>, InstructionStore)>> {
    let reader =
        sources::reader::Reader::install(application, settings).await?;
    if let Some(reader) = &reader {
        reader.validate_roles(&startup.loaded).await?;
    }
    let instructions = InstructionStore::open_async(
        InstructionLoader {
            global: startup.directories.config.clone(),
            project: startup.project.clone(),
        },
        reader.clone(),
    )
    .await?;
    if cli.instruction_sources {
        println!(
            "{}",
            sources::service::format_instructions(
                instructions.snapshot().inventory()
            )
        );
        return Ok(None);
    }
    diagnostics.install(application).await?;
    application
        .start()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(Some((reader, instructions)))
}

/// 安装能力目录、工具、组件与 Provider，并处理模型子命令
async fn install_tooling(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    diagnostics: &Rc<logging::Logging>,
    config: &Config,
) -> Result<Option<Tooling>> {
    let mut models: Models = BTreeMap::new();
    let capabilities =
        magumu_run_controller::capability::Directory::with_external(
            &config.capabilities,
            &config.external_capabilities,
        )?;
    magumu_run_controller::capability::service::install(
        application,
        capabilities.clone(),
    )
    .await?;
    let attachments = magumu::tool_runtime::install_attachments(
        application,
        magumu_run_controller::AttachmentStore::user()?,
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
            magumu_tools_provider::vcs::Directory::contract(),
            false,
        )
        .await?;
    manager.set_configuration(&startup.loaded.document)?;
    manager.set_trust_file(
        startup.directories.state.join("component-trust.json"),
    )?;
    for path in &cli.trust_components {
        manager.approve_full_product(path).await?;
    }
    manager.protect_credentials_with(diagnostics.credential_protector());
    magumu_run_controller::network_audit::install_with_secrets(
        application,
        config.network_audit.clone(),
        Some(startup.directories.state.join("network-audit")),
        diagnostics.secret_registry(),
    )
    .await?;
    magumu_run_controller::components::adapter::install_builtin_with_attachments(application, attachments)
        .await?;
    manager.install_prerequisites(&config.components).await?;
    models.extend(
        magumu_run_controller::components::providers::install(
            application,
            &config.providers,
        )
        .await?,
    );
    let discovery_directory = cli
        .discovery_cache
        .clone()
        .unwrap_or_else(|| startup.directories.cache.join("model-discovery"));
    if let Some(command) = &cli.model_command {
        let text = magumu::model_discovery::execute(
            application,
            &config.providers,
            &discovery_directory,
            command,
            cli.discovery_provider.as_deref(),
        )
        .await?;
        print!("{text}");
        return Ok(None);
    }
    Ok(Some(Tooling {
        models,
        manager,
        tools,
        discovery_directory,
    }))
}

/// Journal、工具注册与 LSP/MCP 的启动结果
struct AgentServices {
    journal: Journal,
    snapshot: Snapshot,
    tool_registrations: Vec<Registration>,
    mcp_available: bool,
}

/// 打开 Journal、工具注册守卫、LSP 与 MCP
async fn open_agent_services(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    tool: &ToolRuntime,
    lsp_runtime: &mut Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: &mut Option<magumu::mcp::Runtime>,
) -> Result<AgentServices> {
    let config = &tool.config;
    let tools = &tool.tools;
    let mut journal_path = cli.journal_path.clone();
    if journal_path.is_none() && !cli.memory {
        let root = workspace_root(&cli.workspace)?;
        let hash = root
            .to_string_lossy()
            .bytes()
            .fold(0xcbf29ce484222325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            });
        startup.directories.create_state()?;
        journal_path =
            Some(startup.directories.state.join(format!("{hash:016x}.jsonl")));
    }
    let (journal, snapshot) = if let Some(path) = journal_path {
        Journal::open(&path)?
    } else {
        (Journal::memory(), Snapshot::default())
    };
    let tool_registrations = tools.builtins()?;
    if startup.trust_project {
        *lsp_runtime = Some(magumu_run_controller::lsp::install(
            application,
            tools,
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
    // 可选实现按发布清单启用；显式服务器配置仍要求对应构件。
    let mcp_available = match magumu::distribution::Installation::current() {
        Ok(installation) => {
            !tool.mcp_settings.servers.is_empty()
                || installation
                    .module_names()
                    .any(|name| name == "magumu_mcp_module")
        }
        Err(magumu::distribution::Error::NotInstalled(_)) => {
            !tool.mcp_settings.servers.is_empty()
        }
        Err(error) => {
            return Err(Error::Configuration(error.to_string()));
        }
    };
    if mcp_available {
        *mcp_runtime = Some(
            magumu::mcp::install(
                application,
                tools.clone(),
                tool.mcp_settings.clone(),
            )
            .await?,
        );
    }
    Ok(AgentServices {
        journal,
        snapshot,
        tool_registrations,
        mcp_available,
    })
}

/// 打开运行期服务后启动 Client、ACP 后端与 Agent
async fn install_agent_runtime(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    tool: ToolRuntime,
    lsp_runtime: &mut Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: &mut Option<magumu::mcp::Runtime>,
) -> Result<Running> {
    let services = open_agent_services(
        application,
        cli,
        startup,
        &tool,
        lsp_runtime,
        mcp_runtime,
    )
    .await?;
    start_agent_runtime(application, cli, startup, tool, services).await
}

/// 启动 Coordinator、Knowledge 维护、ACP 后端与前台 Agent
async fn start_agent_runtime(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    tool: ToolRuntime,
    services: AgentServices,
) -> Result<Running> {
    let ToolRuntime {
        config,
        models,
        manager,
        tools,
        theme,
        images,
        terminal,
        bindings,
        localization,
        localized_resources,
        mcp_settings: _,
        configuration_guard,
        discovery_directory,
    } = tool;
    let external_configurations = config.external_agents.clone();
    let discovery_providers = config.providers.clone();
    let default_role = config.default_role()?.name.clone();
    let default_workspace = cli.workspace.clone();
    let manifests = config.components.clone();
    let provider_definitions = config.providers.clone();
    let knowledge = magumu::knowledge::open(
        &startup.directories,
        &cli.workspace,
        cli.memory,
    )?;
    let background_config = config.knowledge_settings();
    let (StartedSession { runtime, client }, startup_hold) =
        start_for_initialization(
            application.clone(),
            config.agent,
            models,
            tools,
            services.journal,
            services.snapshot,
            Some(knowledge.clone()),
        )?;
    // 模型与协调器就绪后才启动维护；默认关闭的配置不会产生后台请求
    let background =
        magumu_run_controller::knowledge::KnowledgeBackground::start(
            knowledge.clone(),
            runtime.clone(),
            background_config,
            cli.workspace.clone(),
        )
        .await?;
    let mut snapshot = client.snapshot().await?;
    let acp_module = if cli.acp_stdio || !external_configurations.is_empty() {
        Some(magumu::acp_module::official()?)
    } else {
        None
    };
    if let Some(module) = &acp_module {
        magumu_acp::backend::install_with_module(
            application,
            &external_configurations,
            module.clone(),
        )
        .await?;
    } else {
        magumu_acp::backend::install(application, &external_configurations)
            .await?;
    }
    manager.set_client(client.clone(), &provider_definitions);
    if let Some(source) = startup.loaded.winners.get("/providers") {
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
    snapshot = recover_agent_models(&client, snapshot).await?;
    let (snapshot, launch_agent) = create_agents(
        &client,
        cli,
        &default_role,
        &default_workspace,
        snapshot,
    )
    .await?;
    startup_hold.release().await?;
    startup.timings.record("agents.ready");
    Ok(Running {
        runtime,
        client,
        background,
        snapshot,
        manager,
        theme,
        images,
        terminal,
        bindings,
        localization,
        localized_resources,
        manifests,
        discovery_providers,
        discovery_directory,
        knowledge,
        configuration_guard,
        mcp_available: services.mcp_available,
        acp_module,
        launch_agent,
        default_role,
        default_workspace,
        tool_registrations: services.tool_registrations,
    })
}

/// 候选模型全部发布后再解析恢复身份，准备中的组件不会被判成缺失
async fn recover_agent_models(
    client: &Client,
    snapshot: Snapshot,
) -> Result<Snapshot> {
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
    client.snapshot().await
}

/// 创建显式外部 Agent，必要时补建默认 Builder Agent
async fn create_agents(
    client: &Client,
    cli: &Cli,
    default_role: &str,
    default_workspace: &std::path::Path,
    mut snapshot: Snapshot,
) -> Result<(Snapshot, Option<Id>)> {
    let mut launch_agent = None;
    if let Some(backend) = &cli.external_agent {
        launch_agent = Some(
            client
                .command(Command::CreateExternalAgent {
                    name: "ACP".into(),
                    role: default_role.to_owned(),
                    backend: backend.clone(),
                    workspace: default_workspace.to_owned(),
                })
                .await?,
        );
        snapshot = client.snapshot().await?;
    }
    if snapshot.agents.is_empty()
        && snapshot.retired_agents.is_empty()
        && !cli.acp_stdio
    {
        let model = cli.requested_model.clone().unwrap_or_default();
        client
            .command(Command::CreateAgent {
                name: "Builder".into(),
                role: default_role.to_owned(),
                model,
                workspace: cli.workspace.clone(),
            })
            .await?;
        snapshot = client.snapshot().await?;
    }
    Ok((snapshot, launch_agent))
}

/// TUI 装配所需的组件、来源与展示设置
struct TuiSetup {
    manager: Rc<components::Manager>,
    default_role: String,
    theme: magumu_tui::configuration::theme::ThemeConfig,
    images: magumu_tui::configuration::ImageSettings,
    terminal: magumu_tui::embedded_terminal::Settings,
    bindings: magumu_tui::Bindings,
    localization: magumu_i18n::Settings,
    localized_resources: Vec<magumu_tui::localization::Registration>,
    manifests: Vec<ComponentConfig>,
    discovery_providers: Vec<ProviderConfig>,
    discovery_directory: PathBuf,
    knowledge: magumu_run_controller::knowledge::KnowledgeRuntime,
    mcp_available: bool,
}

/// 按 ACP、headless 或 TUI 分支运行前台，再等待知识维护关闭
async fn run_frontend(
    application: &Application,
    cli: &Cli,
    startup: &Startup,
    running: Running,
) -> Result<()> {
    let Running {
        runtime,
        client,
        background,
        snapshot,
        manager,
        theme,
        images,
        terminal,
        bindings,
        localization,
        localized_resources,
        manifests,
        discovery_providers,
        discovery_directory,
        knowledge,
        mcp_available,
        acp_module,
        launch_agent,
        default_role,
        default_workspace,
        configuration_guard: _configuration_guard,
        tool_registrations: _tool_registrations,
    } = running;
    let outcome = if cli.acp_stdio {
        run_acp(
            runtime,
            default_workspace,
            default_role,
            cli.requested_model.clone(),
            acp_module,
        )
        .await
    } else if cli.headless {
        run_headless(&client, cli, snapshot, launch_agent).await
    } else {
        let setup = TuiSetup {
            manager,
            default_role,
            theme,
            images,
            terminal,
            bindings,
            localization,
            localized_resources,
            manifests,
            discovery_providers,
            discovery_directory,
            knowledge,
            mcp_available,
        };
        run_tui(application, startup, client, setup).await
    };
    outcome.and(background.shutdown().await)
}

/// 在官方 ACP 模块上运行独占 stdio 会话
async fn run_acp(
    runtime: ActorClient,
    workspace: PathBuf,
    role: String,
    model: Option<String>,
    module: Option<magumu_acp::ModuleLocation>,
) -> Result<()> {
    magumu_acp::component::run_with_module(
        runtime,
        workspace,
        role,
        model.unwrap_or_default(),
        module.ok_or_else(|| {
            Error::Configuration("ACP官方模块尚未由宿主登记".into())
        })?,
    )
    .await
}

/// 发送一次 headless 消息并等待终态，超时或需交互即失败
async fn run_headless(
    client: &Client,
    cli: &Cli,
    snapshot: Snapshot,
    launch_agent: Option<Id>,
) -> Result<()> {
    let agent =
        launch_agent.unwrap_or_else(|| *snapshot.agents.keys().next().unwrap());
    let task = client
        .command(Command::SendMessage {
            agent,
            text: cli.prompt.clone(),
            blocks: vec![],
        })
        .await?;
    let mut events = client.subscribe();
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let snapshot = client.snapshot().await?;
            let execution =
                snapshot.execution(task).ok_or(Error::Interrupted)?;
            let state = &execution.state;
            if matches!(
                state,
                TaskState::Completed
                    | TaskState::Failed
                    | TaskState::Cancelled
                    | TaskState::Interrupted
            ) {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&snapshot.turns[&task])?
                );
                return if *state == TaskState::Completed {
                    Ok::<_, Error>(())
                } else {
                    Err(execution.error.clone().unwrap_or(Error::Interrupted))
                };
            }
            if *state == TaskState::AwaitingInput {
                return Err(Error::PermissionDenied(
                    concat!(
                        "headless mode requires explicit ",
                        "interactive authorization; run TUI"
                    )
                    .into(),
                ));
            }
            let _ = events.recv().await;
        }
    })
    .await
    .map_err(|_| Error::Model("headless timeout".into()))
    .and_then(|r| r)
}

/// 在首屏与业务输入前装配官方 UI、命令与展示设置
async fn run_tui(
    application: &Application,
    startup: &Startup,
    client: Client,
    setup: TuiSetup,
) -> Result<()> {
    let bindings = setup.bindings.clone();
    let setup_client = client.clone();
    magumu_tui::run_with_setup(client, bindings, |ui| async move {
        configure_tui(application, setup_client, setup, ui.clone()).await?;
        project_trust::commit_activation(startup)?;
        ui.configure_project_trust(startup.trust_status.into());
        Ok(())
    })
    .await
}

/// 同一 Desktop 的可信 UI 装配，供普通启动和首屏后激活共用。
async fn configure_tui(
    application: &Application,
    client: Client,
    setup: TuiSetup,
    ui: magumu_tui::components::DesktopSession,
) -> Result<()> {
    let TuiSetup {
        manager,
        default_role,
        theme,
        images,
        terminal,
        bindings: _,
        localization,
        localized_resources,
        manifests,
        discovery_providers,
        discovery_directory,
        knowledge,
        mcp_available,
    } = setup;
    let setup_application = application.clone();
    let skill_client = client.clone();
    // 官方提供者与命令在首个业务输入前固定，避免首轮正文准备
    // 与主题/语法/展示器发布竞争；所有代码仍经 Manager 装配。
    async move {
        ui.configure_default_role(default_role)?;
        ui.configure_images(images)?;
        ui.configure_terminal(terminal).await?;
        ui.configure_localization(localization.language, localized_resources)?;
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
        magumu::collaboration_commands::install(&setup_application, &parent)
            .await?;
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
        sources::skills::commands::install(
            &setup_application,
            &parent,
            skill_client,
        )
        .await?;
        record_ui_setup_stage("input_commands", started);
        magumu::model_discovery::commands::install(
            &setup_application,
            &parent,
            discovery_providers,
            discovery_directory,
        )
        .await?;
        magumu::knowledge::commands::install(
            &setup_application,
            &parent,
            knowledge,
        )
        .await?;
        record_ui_setup_stage("model_commands", started);
        let result = presentation::configure(&ui, theme).await;
        record_ui_setup_stage("presentation", started);
        result
    }
    .await
}

/// 按 LSP、MCP、Application 顺序关闭并记录退出；信任落盘最后执行
async fn shutdown_application(
    application: Application,
    lsp_runtime: Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: Option<magumu::mcp::Runtime>,
    diagnostics: Rc<logging::Logging>,
    result: Result<()>,
    _startup: &Startup,
) -> Result<()> {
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
        .map_err(|error| Error::Protocol(error.to_string()));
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
