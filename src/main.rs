//! MyNutritionPal command-line entry point.

use std::{io::Read, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use mynutritionpal::{
    Config, Ledger,
    auth::{NewToken, scopes::Actor},
};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "mynutritionpal",
    version,
    about = "Self-hosted, MCP-native nutrition tracking server"
)]
struct Cli {
    #[command(flatten)]
    config: Config,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP server (default).
    Serve,
    /// Exit successfully if the local server answers `/healthz` (for container health checks).
    Healthcheck,
    /// Manage personal access tokens.
    #[command(subcommand)]
    Token(TokenCommand),
    /// Set the owner password used to approve OAuth clients (reads it from stdin).
    SetPassword,
    /// Write a consistent database backup to the backup directory.
    Backup,
    /// Export all data as JSON to a file (or stdout with `-`).
    Export {
        /// Output path.
        #[arg(default_value = "-")]
        out: PathBuf,
    },
    /// Import a MyNutritionPal JSON export, adding records that do not exist yet.
    Import {
        /// Input path.
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Create a token. The secret is printed once.
    Create {
        /// Name, e.g. "Claude Desktop".
        #[arg(long)]
        name: String,
        /// Space- or comma-separated scopes: read, write, delete, data:export, data:import, admin, or specific ones.
        #[arg(long, default_value = "read write")]
        scopes: String,
        /// Expire after this many days.
        #[arg(long)]
        expires_in_days: Option<u32>,
    },
    /// List tokens.
    List {
        /// Include revoked tokens.
        #[arg(long)]
        all: bool,
    },
    /// Revoke a token by id.
    Revoke {
        /// Token id (`tok_…`).
        id: String,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("MYNUTRITIONPAL_LOG")
                .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    if matches!(cli.command, Some(Command::Healthcheck)) {
        let url = format!("http://127.0.0.1:{}/healthz", cli.config.bind.port());
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(4))
            .build()?;
        client.get(url).send().await?.error_for_status()?;
        return Ok(());
    }
    if let Some(parent) = cli
        .config
        .database
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let ledger = Ledger::open(cli.config).await?;
    let admin = Actor::local();
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => mynutritionpal::server::serve(ledger).await?,
        Command::Healthcheck => unreachable!("handled above"),
        Command::Token(TokenCommand::Create {
            name,
            scopes,
            expires_in_days,
        }) => {
            let created = ledger
                .create_token(
                    &admin,
                    NewToken {
                        name,
                        scopes: scopes.replace(',', " "),
                        expires_in_days,
                    },
                )
                .await?;
            println!("{}", created.token);
            eprintln!(
                "Created {} with scopes `{}`. Store the token now; it is not shown again.",
                created.info.id, created.info.scopes
            );
        }
        Command::Token(TokenCommand::List { all }) => {
            for t in ledger.list_tokens(&admin, all).await? {
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    t.id,
                    t.kind,
                    t.name,
                    t.scopes,
                    t.last_used_at.unwrap_or_else(|| "never used".into()),
                    t.revoked_at
                        .map_or_else(String::new, |r| format!("revoked {r}"))
                );
            }
        }
        Command::Token(TokenCommand::Revoke { id }) => {
            ledger.revoke_token(&admin, &id).await?;
            eprintln!("Revoked {id}");
        }
        Command::SetPassword => {
            let mut password = String::new();
            std::io::stdin().read_to_string(&mut password)?;
            mynutritionpal::auth::set_owner_password(
                ledger.pool(),
                password.trim_end_matches(['\r', '\n']),
            )
            .await?;
            eprintln!("Owner password updated.");
        }
        Command::Backup => {
            let result = ledger.backup(&admin).await?;
            println!("{}", result["path"].as_str().unwrap_or_default());
        }
        Command::Export { out } => {
            let doc = serde_json::to_string_pretty(&ledger.export_json(&admin).await?)?;
            if out.as_os_str() == "-" {
                println!("{doc}");
            } else {
                std::fs::write(&out, doc)?;
                eprintln!("Exported to {}", out.display());
            }
        }
        Command::Import { file } => {
            let doc = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
            let preview = ledger.import_json(&admin, doc, None).await;
            let token = match preview {
                Err(mynutritionpal::error::Error::ConfirmationRequired {
                    preview,
                    confirmation_token,
                }) => {
                    eprintln!("{}", serde_json::to_string_pretty(&preview)?);
                    confirmation_token
                }
                Err(e) => return Err(e.into()),
                Ok(_) => unreachable!("imports always preview first"),
            };
            let doc = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
            let report = ledger.import_json(&admin, doc, Some(&token)).await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    }
    Ok(())
}
