//! `run` — PENDIENTE de portar (ver rust-port-spec.md).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct RunArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &RunArgs) -> Result<Outcome> {
    anyhow::bail!("run: not yet ported")
}
