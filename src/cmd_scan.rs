//! `scan` — PENDIENTE de portar (ver rust-port-spec.md).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct ScanArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &ScanArgs) -> Result<Outcome> {
    anyhow::bail!("scan: not yet ported")
}
