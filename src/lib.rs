pub mod app;
pub mod config;
pub mod db;
pub mod http;
pub mod integrations;
pub mod mcp;
pub mod model;
pub mod semantic;
pub mod search;
pub mod sources;
pub mod stats;
pub mod sync;
pub mod util;

use anyhow::Result;
use rusqlite::Connection;
use std::path::PathBuf;

pub const APP_NAME: &str = "回卷 · Scrollog";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default archive location: ~/.scrollog/memory.db (override with SCROLLOG_DB).
pub fn default_db_path() -> PathBuf {
    if let Ok(p) = std::env::var("SCROLLOG_DB") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    util::home_dir().join(".scrollog").join("memory.db")
}

pub fn open_default() -> Result<Connection> {
    db::open_db(&default_db_path())
}
