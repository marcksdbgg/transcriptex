//! transcriptex — punto de entrada y despachador de subcomandos.
mod asr;
mod audio;
mod cmd_asr;
mod cmd_audit;
mod cmd_cookies;
mod cmd_doctor;
mod cmd_run;
mod cmd_scan;
mod cmd_search;
mod cmd_transcribe;
mod cmd_video;
mod config;
mod fsutil;
mod index;
mod models;
mod net;
mod realtime;
mod report;
mod subtitles;
mod tiktok;
mod tools;
mod urls;
mod util;
mod youtube;
mod ytdlp;

use clap::{Parser, Subcommand};
use report::{Outcome, EXIT_FATAL, EXIT_INTERRUPTED};

const TOP_DESCRIPTION: &str = "transcriptex — YouTube transcript CLI (no API key required).

Export transcripts from YouTube channels, transcribe local media, capture
live audio, audit transcript collections, search across transcripts and
analyze TikTok links — all from a single self-contained binary (whisper.cpp
for local ASR; yt-dlp, ffmpeg and models are downloaded and versioned
automatically on first use).";

const TOP_EPILOG: &str = "Quick start:
  transcriptex setup
  transcriptex cookies
  transcriptex run \"https://www.youtube.com/@channel\" -o ./output
  transcriptex scan \"output/My Channel\" --no-interactive
  transcriptex search \"output/My Channel\" \"keyword\"
  transcriptex asr \"output/My Channel\" --device cuda --language es --include-failed
  transcriptex transcribe video.mp4 --format srt
  transcriptex tiktok \"https://www.tiktok.com/@cuenta/video/123\"

Subcommands:
  run         Export subtitles from every video in a YouTube channel.
  scan        Cross-reference a channel's videos with transcripts on disk.
  audit       Compare a channel's index against actual transcript files.
  search      Search transcripts by keyword, phrase, regex, or video ID.
  asr         Transcribe 'no_subtitles' videos locally with Whisper (GPU).
  transcribe  Transcribe local files or video URLs with Whisper.
  realtime    Live transcription of system audio / microphone.
  cookies     Set up or manage YouTube cookies for authenticated downloads.
  tiktok      Full TikTok analysis: metadata, transcript, OCR keyframes, comments.
  video       Full analysis of any video link (YouTube, Shorts, playlists, Instagram, X…).
  config      Persistent defaults (language, model, device, output folders).
  doctor      Show versions of the binary, tools, models and GPU backend.
  setup       Download tools and the default model ahead of time.

Configuration (flag > TRANSCRIPTEX_* env var > config.toml > default):
  transcriptex config init | show | keys | set KEY VALUE
  TRANSCRIPTEX_LANGUAGE / _MODEL / _DEVICE / _VIDEO_OUTPUT / _TIKTOK_OUTPUT / _RUN_OUTPUT ...

Environment variables:
  TRANSCRIPTEX_HOME          Data folder for models and tools (portable installs).
  TRANSCRIPTEX_SYSTEM_TOOLS  1 = prefer yt-dlp from PATH over the managed copy.
  TRANSCRIPTEX_YTDLP / TRANSCRIPTEX_FFMPEG / TRANSCRIPTEX_DENO  explicit tool paths.

Exit codes (consistent across every subcommand):
  0  success — every item processed without errors
  1  fatal error — bad arguments, missing files, network failure
  2  completed with warnings — some items failed, no matches, etc.

See README.md for the full command reference and architecture overview.";

#[derive(Parser)]
#[command(name = "transcriptex", version, about = TOP_DESCRIPTION, after_help = TOP_EPILOG,
          disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Run(cmd_run::RunArgs),
    Audit(cmd_audit::AuditArgs),
    Search(cmd_search::SearchArgs),
    Asr(cmd_asr::AsrArgs),
    Transcribe(cmd_transcribe::TranscribeArgs),
    Realtime(realtime::RealtimeArgs),
    Scan(cmd_scan::ScanArgs),
    Cookies(cmd_cookies::CookiesArgs),
    Tiktok(tiktok::TiktokArgs),
    Video(cmd_video::VideoArgs),
    Config(config::ConfigArgs),
    Doctor(cmd_doctor::DoctorArgs),
    Setup(cmd_doctor::SetupArgs),
}

const SUBCOMMANDS: &[&str] = &["run", "audit", "search", "asr", "transcribe", "realtime", "scan", "cookies",
    "tiktok", "video", "config", "doctor", "setup", "help"];

/// Enrutamiento sin subcomando (el primer argumento decide):
/// - link de TikTok → `tiktok`
/// - canal de YouTube (`/@x`, `/channel/…`, `/c/…`, `/user/…`, con o sin pestaña) → `run`
/// - cualquier otro link http(s) (video, Short, playlist, Instagram, X, Vimeo…) → `video`
/// - archivo local existente → `transcribe`
/// - cualquier otra cosa → `run` (compatibilidad con la versión 0.1)
pub fn normalize_argv(argv: Vec<String>) -> Vec<String> {
    let Some(first) = argv.first() else {
        return vec!["--help".into()];
    };
    if SUBCOMMANDS.contains(&first.as_str()) || first.starts_with('-') {
        return argv;
    }
    let command = route(first);
    std::iter::once(command.to_string()).chain(argv).collect()
}

pub fn route(first: &str) -> &'static str {
    if tiktok::client::is_tiktok_url(first) {
        return "tiktok";
    }
    if is_youtube_channel(first) {
        return "run";
    }
    if util::is_url(first) {
        return "video";
    }
    if std::path::Path::new(first).is_file() {
        return "transcribe";
    }
    "run"
}

pub fn is_youtube_channel(value: &str) -> bool {
    static CHANNEL: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r"^/(@[^/]+|channel/[^/]+|c/[^/]+|user/[^/]+)(/(videos|shorts|streams|playlists|featured|about|community|releases|podcasts))?/?$").unwrap()
    });
    let value = if value.contains("://") { value.to_string() } else { format!("https://{value}") };
    let Ok(u) = url::Url::parse(&value) else { return false };
    let host = u.host_str().unwrap_or("").to_lowercase();
    (host == "youtube.com" || host.ends_with(".youtube.com")) && CHANNEL.is_match(u.path())
}

fn main() {
    #[cfg(windows)]
    enable_utf8_console();
    // config.toml → variables TRANSCRIPTEX_* (sin pisar las del entorno) antes de leer los flags.
    config::apply_to_env();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let argv = normalize_argv(argv);
    let cli = Cli::parse_from(std::iter::once("transcriptex".to_string()).chain(argv));
    let _ = ctrlc::set_handler(|| {
        if report::interrupted() {
            std::process::exit(EXIT_INTERRUPTED);
        }
        report::set_interrupted();
        eprintln!("\nInterrupted by user.");
    });
    let (name, json, result): (&str, bool, anyhow::Result<Outcome>) = match cli.command {
        Command::Run(a) => ("run", a.report.json, with_json(a.report.json, || cmd_run::execute(&a))),
        Command::Audit(a) => ("audit", a.report.json, with_json(a.report.json, || cmd_audit::execute(&a))),
        Command::Search(a) => ("search", a.report.json, with_json(a.report.json, || cmd_search::execute(&a))),
        Command::Asr(a) => ("asr", a.report.json, with_json(a.report.json, || cmd_asr::execute(&a))),
        Command::Transcribe(a) => ("transcribe", a.report.json, with_json(a.report.json, || cmd_transcribe::execute(&a))),
        Command::Scan(a) => ("scan", a.report.json, with_json(a.report.json, || cmd_scan::execute(&a))),
        Command::Tiktok(a) => ("tiktok", a.report.json, with_json(a.report.json, || tiktok::execute(&a))),
        Command::Video(a) => ("video", a.report.json, with_json(a.report.json, || cmd_video::execute(&a))),
        Command::Config(a) => ("config", a.json, with_json(a.json, || config::execute(&a))),
        Command::Doctor(a) => ("doctor", a.json, with_json(a.json, || cmd_doctor::doctor(&a))),
        Command::Setup(a) => ("setup", a.report.json, with_json(a.report.json, || cmd_doctor::setup(&a))),
        Command::Realtime(a) => ("realtime", false, realtime::execute(&a)),
        Command::Cookies(a) => ("cookies", false, cmd_cookies::execute(&a)),
    };
    let code = match result {
        Ok(outcome) => {
            report::emit_success(name, &outcome);
            outcome.exit_code
        }
        Err(err) => {
            let code = if report::error_type(&err) == "KeyboardInterrupt" || report::interrupted() {
                EXIT_INTERRUPTED
            } else {
                eprintln!("Fatal error: {err:#}");
                EXIT_FATAL
            };
            report::set_json_mode(json);
            report::emit_error(name, &err, code);
            code
        }
    };
    std::process::exit(code);
}

fn with_json<F: FnOnce() -> anyhow::Result<Outcome>>(json: bool, f: F) -> anyhow::Result<Outcome> {
    report::set_json_mode(json);
    f()
}

#[cfg(windows)]
fn enable_utf8_console() {
    extern "system" {
        fn SetConsoleOutputCP(id: u32) -> i32;
    }
    unsafe {
        SetConsoleOutputCP(65001);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn backward_compat_argv() {
        assert_eq!(normalize_argv(vec![]), v(&["--help"]));
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/@foo"]))[0], "run");
        assert_eq!(normalize_argv(v(&["https://www.tiktok.com/\u{ff20}a/video/1"]))[0], "tiktok");
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/@foo/videos"]))[0], "run");
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/channel/UC123"]))[0], "run");
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/watch?v=abc123XYZ_9"]))[0], "video");
        assert_eq!(normalize_argv(v(&["https://youtu.be/abc123XYZ_9"]))[0], "video");
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/shorts/abc123XYZ_9"]))[0], "video");
        assert_eq!(normalize_argv(v(&["https://www.youtube.com/playlist?list=PL1"]))[0], "video");
        assert_eq!(normalize_argv(v(&["https://vimeo.com/123"]))[0], "video");
        assert_eq!(normalize_argv(v(&["Cargo.toml"]))[0], "transcribe");
        assert_eq!(normalize_argv(v(&["scan", "x"])), v(&["scan", "x"]));
        assert_eq!(normalize_argv(v(&["--version"])), v(&["--version"]));
    }

    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn top_help_mentions_quick_start() {
        let help = Cli::command().render_long_help().to_string();
        for needle in ["Quick start", "Exit codes", "transcriptex run", "transcriptex scan", "tiktok"] {
            assert!(help.contains(needle), "{needle}");
        }
    }
}
