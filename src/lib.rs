//! MyNutritionPal: a self-hosted, headless, MCP-native nutrition tracking backend.
#![warn(unreachable_pub, missing_docs)]

pub mod api;
pub mod auth;
mod branding;
pub mod config;
pub mod db;
pub mod domain;
pub mod error;
pub mod mcp;
pub mod providers;
pub mod server;
pub mod service;

pub use config::Config;
pub use error::{Error, Result};
pub use service::Ledger;

/// Current UTC time as an RFC 3339 string with second precision.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// New time-ordered identifier.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}
