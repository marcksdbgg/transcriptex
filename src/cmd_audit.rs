//! `audit` — PENDIENTE de portar (ver rust-port-spec.md).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct AuditArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &AuditArgs) -> Result<Outcome> {
    anyhow::bail!("audit: not yet ported")
}
