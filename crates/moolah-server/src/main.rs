use std::{net::SocketAddr, path::PathBuf};

use clap::{Parser, Subcommand};
use moolah_server::{AppState, provision, router};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "moolah-server", version, about = "Moolah budgeting server")]
struct Cli {
    /// Directory holding control.db and every tenant-*.db file.
    #[arg(long, env = "MOOLAH_DATA_DIR", default_value = "./data", global = true)]
    data_dir: PathBuf,

    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the HTTP API.
    Serve {
        /// Bind address. Defaults to loopback; put TLS or Tailscale in front
        /// before exposing it anywhere else.
        #[arg(long, env = "MOOLAH_BIND", default_value = "127.0.0.1:7878")]
        bind: SocketAddr,
    },
    /// Create a customer and their budget database, and print an API token.
    CreateCustomer {
        #[arg(long)]
        name: String,
        /// Seed the new budget with sample accounts and transactions.
        #[arg(long)]
        demo: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let state = AppState::open(&cli.data_dir)?;

    match cli.command {
        Cmd::Serve { bind } => {
            let listener = tokio::net::TcpListener::bind(bind).await?;
            tracing::info!(%bind, data_dir = %cli.data_dir.display(), "moolah-server listening");
            axum::serve(listener, router(state))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
        }
        Cmd::CreateCustomer { name, demo } => {
            let p = tokio::task::spawn_blocking(move || {
                provision::create_customer(&state, &name, demo)
            })
            .await??;
            println!("customer_id: {}", p.tenant.customer_id);
            println!("database:    {}", p.tenant.db_file);
            println!("token:       {}", p.token.plaintext);
            println!();
            println!("The token is shown only once. For the TUI:");
            println!("  export MOOLAH_TOKEN={}", p.token.plaintext);
        }
    }
    Ok(())
}
