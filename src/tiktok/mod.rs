//! `tiktok` — análisis completo (en construcción).
pub mod client;
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct TiktokArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &TiktokArgs) -> Result<Outcome> {
    anyhow::bail!("tiktok: en construcción")
}
