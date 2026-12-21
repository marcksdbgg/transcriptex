//! `realtime` — PENDIENTE de portar.
use crate::report::Outcome;
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct RealtimeArgs {}

pub fn execute(_args: &RealtimeArgs) -> Result<Outcome> {
    anyhow::bail!("realtime: not yet ported")
}
