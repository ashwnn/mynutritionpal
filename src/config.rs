//! Runtime configuration, read from CLI flags or `NUTRILEDGER_*` environment variables.

use std::{net::SocketAddr, path::PathBuf};

use chrono::NaiveDate;
use chrono_tz::Tz;
use clap::Args;

/// Server configuration.
#[derive(Debug, Clone, Args)]
pub struct Config {
    /// SQLite database file.
    #[arg(
        long,
        env = "NUTRILEDGER_DATABASE",
        default_value = "data/nutriledger.db"
    )]
    pub database: PathBuf,

    /// Address to listen on.
    #[arg(long, env = "NUTRILEDGER_BIND", default_value = "127.0.0.1:8080")]
    pub bind: SocketAddr,

    /// Public base URL clients use to reach the server (used for OAuth metadata).
    #[arg(
        long,
        env = "NUTRILEDGER_PUBLIC_URL",
        default_value = "http://localhost:8080"
    )]
    pub public_url: String,

    /// IANA time zone used to decide what "today" means.
    #[arg(long, env = "NUTRILEDGER_TIMEZONE", default_value = "UTC")]
    pub timezone: Tz,

    /// Daily value reference used for %DV of totals (`us-fda-2016` or `ca-hc-2016`).
    #[arg(long, env = "NUTRILEDGER_DV_REFERENCE", default_value = "us-fda-2016")]
    pub dv_reference: String,

    /// Comma-separated external food providers to enable (`off`, `usda`, `cnf`).
    #[arg(long, env = "NUTRILEDGER_PROVIDERS", default_value = "off,usda,cnf")]
    pub providers: String,

    /// USDA FoodData Central API key (the `usda` provider is disabled without it).
    #[arg(long, env = "NUTRILEDGER_USDA_API_KEY", hide_env_values = true)]
    pub usda_api_key: Option<String>,

    /// Contact (email or URL) sent in the User-Agent to external providers.
    #[arg(
        long,
        env = "NUTRILEDGER_CONTACT",
        default_value = "https://github.com/ashwnn/nutriledger"
    )]
    pub contact: String,

    /// Owner password for the OAuth consent page. Stored as an Argon2 hash.
    #[arg(long, env = "NUTRILEDGER_OWNER_PASSWORD", hide_env_values = true)]
    pub owner_password: Option<String>,

    /// Extra allowed `Host` header values for the MCP endpoint (comma-separated).
    #[arg(long, env = "NUTRILEDGER_ALLOWED_HOSTS", default_value = "")]
    pub allowed_hosts: String,

    /// Directory for backups made through the API (default: `backups/` next to the database).
    #[arg(long, env = "NUTRILEDGER_BACKUP_DIR")]
    pub backup_dir: Option<PathBuf>,
}

impl Config {
    /// Today's date in the configured time zone.
    pub fn today(&self) -> NaiveDate {
        chrono::Utc::now()
            .with_timezone(&self.timezone)
            .date_naive()
    }

    /// Public base URL without a trailing slash.
    pub fn base_url(&self) -> &str {
        self.public_url.trim_end_matches('/')
    }

    /// Where backups are written.
    pub fn backup_dir(&self) -> PathBuf {
        self.backup_dir.clone().unwrap_or_else(|| {
            self.database
                .parent()
                .map_or_else(|| PathBuf::from("backups"), |p| p.join("backups"))
        })
    }

    /// Canonical MCP resource URL.
    pub fn mcp_resource(&self) -> String {
        format!("{}/mcp", self.base_url())
    }

    /// Whether a provider id is enabled.
    pub fn provider_enabled(&self, id: &str) -> bool {
        self.providers
            .split(',')
            .any(|p| p.trim().eq_ignore_ascii_case(id))
    }

    /// Hosts accepted by the MCP endpoint.
    pub fn mcp_allowed_hosts(&self) -> Vec<String> {
        let mut hosts = vec![
            "localhost".to_owned(),
            "127.0.0.1".to_owned(),
            "::1".to_owned(),
        ];
        if let Ok(url) = url::Url::parse(&self.public_url)
            && let Some(host) = url.host_str()
        {
            hosts.push(host.to_owned());
        }
        hosts.extend(
            self.allowed_hosts
                .split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned),
        );
        hosts
    }

    /// Configuration suitable for tests: in-memory paths, no providers.
    pub fn for_tests(database: PathBuf) -> Self {
        Self {
            database,
            bind: "127.0.0.1:0".parse().expect("static address"),
            public_url: "http://localhost:8080".into(),
            timezone: Tz::UTC,
            dv_reference: "us-fda-2016".into(),
            providers: String::new(),
            usda_api_key: None,
            contact: "test".into(),
            owner_password: Some("correct horse battery staple".into()),
            allowed_hosts: String::new(),
            backup_dir: Some(std::env::temp_dir()),
        }
    }
}
