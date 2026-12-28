use anyhow::Result;
use clap::{Parser, Subcommand};
use ember::cli;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "ember",
    version,
    about = "Keep your LLM prompt cache warm — and your token bill predictable."
)]
struct Cli {
    /// Log output format: text (default) or json
    #[arg(long, global = true, default_value = "text")]
    log_format: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize ember in a project and configure detected agents and providers
    Init {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        no_agents: bool,
        #[arg(long)]
        no_providers: bool,
        #[arg(long)]
        probe_only: bool,
    },
    /// Restore agent backups and remove .ember/ from a project
    Uninstall {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        verify: bool,
    },
    /// Start the ember local proxy daemon
    Serve {
        #[arg(long)]
        bind: Option<String>,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        foreground: bool,
    },
    /// Stop the running ember daemon
    Stop,
    /// Show daemon status and recent activity
    Status {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, short)]
        verbose: bool,
        #[arg(long)]
        json: bool,
    },
    /// Diagnose daemon, providers, agents, and recent traffic
    Doctor {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        fix: bool,
        #[arg(long)]
        costs: bool,
    },
    /// Universal wrapper: set proxy/ember env vars and exec any agent command
    Wrap {
        #[arg(trailing_var_arg = true, required = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Register an agent manifest in ~/.ember/agents.d/
    Agent {
        #[command(subcommand)]
        action: AgentSingularAction,
    },
    /// Guided validation scenarios and cost cross-checks
    Validation {
        #[command(subcommand)]
        action: ValidationAction,
    },
    /// Snapshot and compare spend to measure routing savings
    Savings {
        #[command(subcommand)]
        action: SavingsAction,
    },
    /// Manage user-level daemon service (systemd / launchd)
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Inspect tracked sessions
    Sessions {
        #[command(subcommand)]
        action: SessionsAction,
    },
    /// Cost attribution reports
    Costs {
        #[command(subcommand)]
        action: CostsAction,
    },
    /// Inspect and manually update model pricing table
    Pricing {
        #[command(subcommand)]
        action: PricingAction,
    },
    /// Utilities for real-traffic fixture captures
    Capture {
        #[command(subcommand)]
        action: CaptureAction,
    },
    /// Detect and configure AI coding agents
    Agents {
        #[command(subcommand)]
        action: AgentsAction,
    },
    /// Discover, list, register, validate, and manage LLM providers
    Providers {
        #[command(subcommand)]
        action: ProvidersAction,
    },
    /// Inspect, override, and suggest prompt-cache TTLs
    Ttl {
        #[command(subcommand)]
        action: TtlAction,
    },
    /// Inspect Anthropic cache keepalive status
    Keepalive {
        #[command(subcommand)]
        action: KeepaliveAction,
    },
    /// Validate and display effective configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Inspect and manage provider and local response caches
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Generate actionable cost and cache optimization advice
    Advise {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        apply_high: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect detected cache, cost, latency, and error anomalies
    Anomalies {
        #[command(subcommand)]
        action: AnomaliesAction,
    },
    /// Inspect statistical pause predictions
    Predict {
        #[command(subcommand)]
        action: PredictAction,
    },
}

#[derive(Subcommand)]
enum DaemonAction {
    Install,
    Uninstall,
    Start,
    Stop,
    Status,
}

#[derive(Subcommand)]
enum SessionsAction {
    List {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        since: Option<String>,
    },
    Show {
        id: String,
    },
    Cost {
        id: String,
    },
}

#[derive(Subcommand)]
enum AgentSingularAction {
    Register {
        name: Option<String>,
        #[arg(long)]
        from_template: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
}

#[derive(Subcommand)]
enum ValidationAction {
    List,
    Discover,
    Run {
        scenario: String,
        #[arg(long)]
        auto: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        warm_model: Option<String>,
        #[arg(long)]
        cold_tier_model: Option<String>,
        #[arg(long)]
        duration: Option<u32>,
        #[arg(long)]
        scenario_file: Option<PathBuf>,
    },
    Report {
        run_id: String,
    },
    Export {
        run_id: String,
        #[arg(long, default_value = "md")]
        format: String,
    },
}

#[derive(Subcommand)]
enum SavingsAction {
    Snapshot {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long, default_value = "1h")]
        since: String,
        #[arg(long)]
        auto: bool,
    },
    Report {
        #[arg(long)]
        baseline: Option<String>,
        #[arg(long)]
        current: Option<String>,
        #[arg(long)]
        latest: bool,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum CostsAction {
    Attribution {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, default_value = "5h")]
        since: String,
        #[arg(long, default_value = "pause_bucket")]
        group_by: String,
        #[arg(long, default_value = "table")]
        format: String,
    },
    Compare {
        #[arg(long)]
        provider: String,
        #[arg(long)]
        from_console_file: PathBuf,
    },
}

#[derive(Subcommand)]
enum PricingAction {
    Show {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    Update {
        #[arg(long)]
        from_file: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CaptureAction {
    Redact { file: PathBuf },
}

#[derive(Subcommand)]
enum AgentsAction {
    List {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    Discover,
    Enable {
        name: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    Disable {
        name: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
}

#[derive(Subcommand)]
enum ProvidersAction {
    /// Discover providers from env vars, localhost endpoints, and other tools' configs
    Discover {
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        auto_add: bool,
        #[arg(long)]
        probe: Option<String>,
        #[arg(long)]
        no_probe: bool,
        #[arg(long)]
        no_scrape: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// List configured providers and key status
    List {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Register a custom provider manifest in ~/.ember/providers.d/
    Register {
        name: Option<String>,
        #[arg(long)]
        from_manifest: Option<PathBuf>,
        #[arg(long)]
        from_template: Option<String>,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Validate configured providers against manifests and env vars
    Validate {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        reachability: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Remove a provider from global config (keeps user manifests)
    Remove {
        name: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Show details for a single provider
    Show {
        name: String,
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum TtlAction {
    List {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    Set {
        model: String,
        duration: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    Suggest {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Run passive TTL learning over recorded turns
    Learn {
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Show empirically learned TTLs
    ShowLearned {
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Apply high-confidence learned TTLs to project config
    ApplyLearned {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Remove learned TTL data for a model
    Forget {
        model: String,
        #[arg(long)]
        project: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum AnomaliesAction {
    List {
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long, default_value_t = 50)]
        limit: i64,
        #[arg(long)]
        json: bool,
    },
    Show {
        id: i64,
    },
    Clear {
        #[arg(long)]
        project: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum PredictAction {
    Status {
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum KeepaliveAction {
    Status,
}

#[derive(Subcommand)]
enum ConfigAction {
    Validate {
        #[arg(long)]
        config: Option<PathBuf>,
    },
    Show {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Migrate deprecated config keys (e.g. cold_tier_order -> warm_alternatives)
    Migrate {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CacheAction {
    /// Show unified provider cache warmth and ember response cache status
    Status {
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Clear ember's response cache for a project
    Clear {
        #[arg(long)]
        project: String,
        #[arg(long)]
        all: bool,
    },
    /// Inspect cached prefixes and response cache entries for a project
    Inspect {
        #[arg(long)]
        project: String,
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if cli.log_format.eq_ignore_ascii_case("json") {
        tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    match cli.command {
        Commands::Init {
            project,
            yes,
            dry_run,
            no_agents,
            no_providers,
            probe_only,
        } => {
            cli::init::run(
                &project,
                cli::init::InitOptions {
                    yes,
                    dry_run,
                    no_agents,
                    no_providers,
                    probe_only,
                },
            )
            .await
        }
        Commands::Uninstall {
            project,
            yes,
            verify,
        } => cli::uninstall::run(&project, yes, verify),
        Commands::Serve { bind, config, .. } => cli::serve::run_serve(bind, config).await,
        Commands::Stop => cli::serve::run_stop(),
        Commands::Status {
            config,
            verbose,
            json,
        } => cli::status::run(config.as_deref(), verbose, json).await,
        Commands::Doctor {
            project,
            config,
            json,
            fix,
            costs,
        } => cli::doctor::run(&project, config.as_deref(), json, fix, costs).await,
        Commands::Wrap { command } => cli::wrap::run(&command).await,
        Commands::Agent { action } => match action {
            AgentSingularAction::Register {
                name,
                from_template,
                project,
            } => cli::agents::register(name.as_deref(), from_template.as_deref(), &project),
        },
        Commands::Validation { action } => match action {
            ValidationAction::List => cli::validation::list(),
            ValidationAction::Discover => cli::validation::discover(),
            ValidationAction::Run {
                scenario,
                auto,
                dry_run,
                provider,
                agent,
                model,
                warm_model,
                cold_tier_model,
                duration,
                scenario_file,
            } => {
                cli::validation::run(
                    &scenario,
                    cli::validation::RunOptions {
                        auto,
                        dry_run,
                        provider: provider.as_deref(),
                        agent: agent.as_deref(),
                        model: model.as_deref(),
                        warm_model: warm_model.as_deref(),
                        cold_tier_model: cold_tier_model.as_deref(),
                        duration_mins: duration,
                        scenario_file: scenario_file.as_deref(),
                    },
                )
                .await
            }
            ValidationAction::Report { run_id } => cli::validation::report(&run_id),
            ValidationAction::Export { run_id, format } => {
                cli::validation::export(&run_id, &format)
            }
        },
        Commands::Savings { action } => match action {
            SavingsAction::Snapshot {
                name,
                project,
                since,
                auto,
            } => cli::savings::snapshot_cmd(name.as_deref(), project.as_deref(), &since, auto),
            SavingsAction::Report {
                baseline,
                current,
                latest,
                project,
                since,
                json,
            } => cli::savings::report_cmd(
                baseline.as_deref(),
                current.as_deref(),
                latest,
                project.as_deref(),
                since.as_deref(),
                json,
            ),
        },
        Commands::Daemon { action } => {
            let act = match action {
                DaemonAction::Install => "install",
                DaemonAction::Uninstall => "uninstall",
                DaemonAction::Start => "start",
                DaemonAction::Stop => "stop",
                DaemonAction::Status => "status",
            };
            cli::serve::run_daemon(act)
        }
        Commands::Sessions { action } => match action {
            SessionsAction::List {
                project,
                agent,
                since,
            } => cli::sessions::list(&project, agent.as_deref(), since.as_deref()),
            SessionsAction::Show { id } => cli::sessions::show(&id),
            SessionsAction::Cost { id } => cli::sessions::cost(&id),
        },
        Commands::Costs { action } => match action {
            CostsAction::Attribution {
                project,
                since,
                group_by,
                format,
            } => cli::costs::attribution(&project, &since, &group_by, &format),
            CostsAction::Compare {
                provider,
                from_console_file,
            } => cli::costs::compare(&provider, &from_console_file),
        },
        Commands::Pricing { action } => match action {
            PricingAction::Show { config } => cli::pricing::show(config.as_deref()),
            PricingAction::Update { from_file, config } => {
                cli::pricing::update_from_file(&from_file, config.as_deref())
            }
        },
        Commands::Capture { action } => match action {
            CaptureAction::Redact { file } => cli::capture::redact(&file),
        },
        Commands::Agents { action } => match action {
            AgentsAction::List { project } => cli::agents::list(&project),
            AgentsAction::Discover => cli::agents::discover(),
            AgentsAction::Enable { name, project } => cli::agents::enable(&name, &project),
            AgentsAction::Disable { name, project } => cli::agents::disable(&name, &project),
        },
        Commands::Providers { action } => match action {
            ProvidersAction::Discover {
                yes,
                auto_add,
                probe,
                no_probe,
                no_scrape,
                config,
            } => {
                cli::providers::discover(cli::providers::DiscoverOptions {
                    yes,
                    auto_add,
                    probe_url: probe,
                    no_probe,
                    no_scrape,
                    probe_only: false,
                    config_path: config,
                })
                .await
            }
            ProvidersAction::List { config, json } => cli::providers::list(config.as_deref(), json),
            ProvidersAction::Register {
                name,
                from_manifest,
                from_template,
                config,
            } => cli::providers::register(
                name.as_deref(),
                from_manifest.as_deref(),
                from_template.as_deref(),
                config.as_deref(),
            ),
            ProvidersAction::Validate {
                name,
                reachability,
                config,
            } => cli::providers::validate(name.as_deref(), reachability, config.as_deref()).await,
            ProvidersAction::Remove { name, yes, config } => {
                cli::providers::remove(&name, yes, config.as_deref())
            }
            ProvidersAction::Show { name, config } => {
                cli::providers::show(&name, config.as_deref())
            }
        },
        Commands::Ttl { action } => match action {
            TtlAction::List { project } => cli::ttl::list(&project),
            TtlAction::Set {
                model,
                duration,
                project,
            } => cli::ttl::set(&model, &duration, &project),
            TtlAction::Suggest { project } => cli::ttl::suggest(&project),
            TtlAction::Learn { project } => cli::ttl::learn(project.as_deref()),
            TtlAction::ShowLearned { project, json } => {
                cli::ttl::show_learned(project.as_deref(), json)
            }
            TtlAction::ApplyLearned { project } => cli::ttl::apply_learned(&project),
            TtlAction::Forget { model, project } => cli::ttl::forget(&model, project.as_deref()),
        },
        Commands::Keepalive { action } => match action {
            KeepaliveAction::Status => cli::keepalive::status().await,
        },
        Commands::Config { action } => match action {
            ConfigAction::Validate { config } => cli::config::validate(config.as_deref()),
            ConfigAction::Show { project } => cli::config::show(&project),
            ConfigAction::Migrate { project, config } => {
                cli::config::migrate(&project, config.as_deref())
            }
        },
        Commands::Cache { action } => match action {
            CacheAction::Status { project, json } => cli::cache::status(project.as_deref(), json),
            CacheAction::Clear { project, all } => cli::cache::clear(&project, all),
            CacheAction::Inspect { project, json } => cli::cache::inspect(&project, json),
        },
        Commands::Advise {
            project,
            apply_high,
            json,
        } => cli::advise::run(&project, apply_high, json),
        Commands::Anomalies { action } => match action {
            AnomaliesAction::List {
                project,
                limit,
                json,
            } => cli::anomalies::list(project.as_deref(), limit, json),
            AnomaliesAction::Show { id } => cli::anomalies::show(id),
            AnomaliesAction::Clear { project } => cli::anomalies::clear(project.as_deref()),
        },
        Commands::Predict { action } => match action {
            PredictAction::Status { project, json } => {
                cli::predict::status(project.as_deref(), json)
            }
        },
    }
}
