//! `search` — PENDIENTE de portar (ver rust-port-spec.md).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct SearchArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &SearchArgs) -> Result<Outcome> {
    anyhow::bail!("search: not yet ported")
}
