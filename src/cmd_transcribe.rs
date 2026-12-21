//! `transcribe` (en construcción).
use crate::report::{Outcome, ReportFlags};
use anyhow::Result;

#[derive(Debug, clap::Args)]
pub struct TranscribeArgs {
    #[command(flatten)]
    pub report: ReportFlags,
}

pub fn execute(_args: &TranscribeArgs) -> Result<Outcome> {
    anyhow::bail!("transcribe: en construcción")
}
