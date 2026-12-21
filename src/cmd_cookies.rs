//! `cookies` — PENDIENTE de portar.
use crate::report::Outcome;
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct CookiesArgs {}

pub fn execute(_args: &CookiesArgs) -> Result<Outcome> {
    anyhow::bail!("cookies: not yet ported")
}

/// Ruta de cookies guardadas ("" si no hay).
pub fn stored_cookies_file() -> String {
    String::new()
}
