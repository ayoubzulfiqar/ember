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
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize ember in a project and configure detected agents
    Init {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        no_agents: bool,
    },
    /// Restore agent backups and remove .ember/ from a project
    Uninstall {
        #[arg(long, default_value = ".")]
        project: PathBuf,
        #[arg(long, short)]
        yes: bool,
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
    /// Show daemon status
    Status {
        #[arg(long)]
        config: Option<PathBuf>,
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
    /// Detect and configure AI coding agents
    Agents {
        #[command(subcommand)]
        action: AgentsAction,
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
}

#[derive(Subcommand)]
enum AgentsAction {
    List {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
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
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Init {
            project,
            yes,
            dry_run,
            no_agents,
        } => cli::init::run(&project, yes, dry_run, no_agents),
        Commands::Uninstall { project, yes } => cli::uninstall::run(&project, yes),
        Commands::Serve { bind, config, .. } => cli::serve::run_serve(bind, config).await,
        Commands::Stop => cli::serve::run_stop(),
        Commands::Status { config } => cli::serve::run_status(config.as_deref()).await,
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
        },
        Commands::Agents { action } => match action {
            AgentsAction::List { project } => cli::agents::list(&project),
            AgentsAction::Enable { name, project } => cli::agents::enable(&name, &project),
            AgentsAction::Disable { name, project } => cli::agents::disable(&name, &project),
        },
        Commands::Ttl { action } => match action {
            TtlAction::List { project } => cli::ttl::list(&project),
            TtlAction::Set {
                model,
                duration,
                project,
            } => cli::ttl::set(&model, &duration, &project),
            TtlAction::Suggest { project } => cli::ttl::suggest(&project),
        },
        Commands::Keepalive { action } => match action {
            KeepaliveAction::Status => cli::keepalive::status().await,
        },
        Commands::Config { action } => match action {
            ConfigAction::Validate { config } => cli::config::validate(config.as_deref()),
            ConfigAction::Show { project } => cli::config::show(&project),
        },
    }
}
