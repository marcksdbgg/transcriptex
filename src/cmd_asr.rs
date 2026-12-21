//! `asr` — PENDIENTE de portar (ver rust-port-spec.md).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct AsrArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &AsrArgs) -> Result<Outcome> {
    anyhow::bail!("asr: not yet ported")
}
