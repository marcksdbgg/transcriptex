//! `cookies` — configura/gestiona las cookies de YouTube (port de `cookies.py`).
//!
//! La extracción usa siempre `yt-dlp --cookies-from-browser`, que sabe leer los perfiles de
//! Chrome/Edge/Brave/Firefox/... en Windows, macOS y Linux (corrige el fallo de Python, que
//! buscaba los perfiles de Firefox solo en rutas de Windows).
use crate::report::{self, Outcome, EXIT_OK};
use crate::{out, tools};
use anyhow::{anyhow, Result};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DESCRIPTION: &str = "Extract YouTube cookies from your browser using yt-dlp's built-in cookie extraction. Cookies are saved persistently and used automatically by all subcommands that download from YouTube.";

const EPILOG: &str = "Examples:
  transcriptex cookies
  transcriptex cookies --status
  transcriptex cookies --remove

Exit codes:
  0  cookies configured successfully
  1  fatal error (no browsers found, extraction failed)";

#[derive(Debug, clap::Args)]
#[command(about = "Set up or manage YouTube cookies for authenticated downloads.", long_about = DESCRIPTION, after_help = EPILOG)]
pub struct CookiesArgs {
    /// Show current cookie configuration and exit.
    #[arg(long)]
    pub status: bool,
    /// Delete stored cookies.
    #[arg(long)]
    pub remove: bool,
}

pub const BROWSERS: &[(&str, &str)] = &[
    ("chrome", "Google Chrome"),
    ("firefox", "Mozilla Firefox"),
    ("edge", "Microsoft Edge"),
    ("brave", "Brave"),
    ("opera", "Opera"),
    ("vivaldi", "Vivaldi"),
    ("chromium", "Chromium"),
    ("safari", "Safari"),
    ("zen", "Zen Browser"),
    ("librewolf", "LibreWolf"),
    ("waterfox", "Waterfox"),
];

const FIREFOX_BASED: &[&str] = &["firefox", "zen", "librewolf", "waterfox"];

const ESSENTIAL_COOKIES: &[&str] = &[
    "VISITOR_INFO1_LIVE", "PREF", "SID", "HSID", "SSID", "APISID", "SAPISID", "LOGIN_INFO", "YSC", "CONSISTENCY",
    "GOOGLE_ABUSE_EXEMPTION", "SIDCC", "__Secure-1PSID", "__Secure-3PSID", "__Secure-1PAPISID", "__Secure-3PAPISID",
    "__Secure-1PSIDTS", "__Secure-3PSIDTS", "__Secure-1PSIDCC", "__Secure-3PSIDCC", "__Secure-ROLLOUT_TOKEN",
    "__Secure-YNID", "SOCS", "AEC", "NID", "1P_JAR", "DV", "CONSENT",
];

pub fn browser_label(browser: &str) -> String {
    BROWSERS.iter().find(|(k, _)| *k == browser).map(|(_, l)| l.to_string()).unwrap_or_else(|| browser.to_string())
}

pub fn cookies_path() -> PathBuf {
    crate::util::config_dir().join("cookies.txt")
}

/// Ruta de cookies guardadas ("" si no hay). Recorta archivos de más de 50 KB (evita HTTP 413).
pub fn stored_cookies_file() -> String {
    let path = cookies_path();
    let Ok(meta) = std::fs::metadata(&path) else { return String::new() };
    if meta.len() as f64 / 1024.0 > 50.0 {
        let tmp = path.with_extension("trim.tmp");
        if let Ok(kept) = filter_essential_cookies(&path, &tmp) {
            if kept > 0 && tmp.exists() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
    path.display().to_string()
}

/// Deja solo las cookies esenciales de YouTube (comentarios y líneas vacías se conservan).
pub fn filter_essential_cookies(src: &Path, dest: &Path) -> Result<usize> {
    let text = std::fs::read_to_string(src)?;
    let mut out = String::new();
    let mut kept = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with('#') || line.trim().is_empty() {
            out.push_str(line);
            continue;
        }
        let parts: Vec<&str> = line.trim_end_matches('\n').split('\t').collect();
        if parts.len() >= 6 && ESSENTIAL_COOKIES.contains(&parts[5]) {
            out.push_str(line);
            kept += 1;
        }
    }
    std::fs::write(dest, out)?;
    Ok(kept)
}

pub fn execute(args: &CookiesArgs) -> Result<Outcome> {
    if args.status {
        show_status();
        return Ok(Outcome::new(json!({}), EXIT_OK));
    }
    if args.remove {
        let path = cookies_path();
        if path.exists() {
            std::fs::remove_file(&path)?;
            out!("  Stored cookies removed.");
        } else {
            out!("  No stored cookies found.");
        }
        return Ok(Outcome::new(json!({}), EXIT_OK));
    }
    let dest = run_interactive_setup()?;
    Ok(Outcome::new(json!({"cookies_file": dest.display().to_string()}), EXIT_OK))
}

fn show_status() {
    let path = cookies_path();
    match std::fs::metadata(&path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_default();
            out!();
            out!("  Cookies are configured.");
            out!("  File     : {}", path.display());
            out!("  Size     : {:.1} KB", meta.len() as f64 / 1024.0);
            out!("  Updated  : {modified}");
            out!();
            out!("  To refresh cookies, run: transcriptex cookies");
            out!("  To remove cookies, run:  transcriptex cookies --remove");
            out!();
        }
        Err(_) => {
            out!();
            out!("  No cookies configured.");
            out!("  YouTube may block bulk downloads without authentication.");
            out!();
            out!("  To set up cookies, run: transcriptex cookies");
            out!();
        }
    }
}

fn which_any(names: &[&str]) -> bool {
    names.iter().any(|n| which::which(n).is_ok())
}

/// Navegadores detectados, en el orden del menú numerado.
pub fn detect_available_browsers() -> Vec<&'static str> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let env = |k: &str| std::env::var(k).unwrap_or_default();
        let (pf, pf86, local) = (env("PROGRAMFILES"), env("PROGRAMFILES(X86)"), env("LOCALAPPDATA"));
        let p = |base: &str, rest: &[&str]| -> PathBuf {
            let mut path = PathBuf::from(base);
            for r in rest {
                path.push(r);
            }
            path
        };
        let table: Vec<(&str, Vec<PathBuf>)> = vec![
            ("chrome", vec![p(&pf, &["Google", "Chrome", "Application", "chrome.exe"]), p(&pf86, &["Google", "Chrome", "Application", "chrome.exe"]), p(&local, &["Google", "Chrome", "Application", "chrome.exe"])]),
            ("firefox", vec![p(&pf, &["Mozilla Firefox", "firefox.exe"]), p(&pf86, &["Mozilla Firefox", "firefox.exe"]), p(&local, &["Mozilla Firefox", "firefox.exe"])]),
            ("edge", vec![p(&pf86, &["Microsoft", "Edge", "Application", "msedge.exe"]), p(&pf, &["Microsoft", "Edge", "Application", "msedge.exe"]), p(&local, &["Microsoft", "Edge", "Application", "msedge.exe"])]),
            ("brave", vec![p(&local, &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"]), p(&pf, &["BraveSoftware", "Brave-Browser", "Application", "brave.exe"])]),
            ("opera", vec![p(&local, &["Programs", "Opera", "opera.exe"]), p(&pf, &["Opera", "opera.exe"])]),
            ("vivaldi", vec![p(&pf, &["Vivaldi", "Application", "vivaldi.exe"]), p(&pf86, &["Vivaldi", "Application", "vivaldi.exe"]), p(&local, &["Vivaldi", "Application", "vivaldi.exe"])]),
            ("chromium", vec![p(&local, &["Chromium", "Application", "chrome.exe"]), p(&pf, &["Chromium", "Application", "chrome.exe"])]),
            ("zen", vec![p(&pf, &["Zen Browser", "zen.exe"]), p(&local, &["Programs", "zen-browser", "zen.exe"]), p(&local, &["zen-browser", "zen.exe"]), p(&pf, &["zen-browser", "zen.exe"])]),
            ("librewolf", vec![p(&pf, &["LibreWolf", "librewolf.exe"]), p(&pf86, &["LibreWolf", "librewolf.exe"]), p(&local, &["LibreWolf", "librewolf.exe"])]),
            ("waterfox", vec![p(&pf, &["Waterfox", "waterfox.exe"]), p(&pf86, &["Waterfox", "waterfox.exe"]), p(&local, &["Waterfox", "waterfox.exe"])]),
        ];
        for (browser, paths) in table {
            if paths.iter().any(|p| p.is_absolute() && p.exists()) {
                found.push(browser);
            }
        }
    } else if cfg!(target_os = "macos") {
        for (browser, app) in [("chrome", "Google Chrome"), ("firefox", "Firefox"), ("edge", "Microsoft Edge"),
                               ("brave", "Brave Browser"), ("opera", "Opera"), ("safari", "Safari"),
                               ("chromium", "Chromium"), ("vivaldi", "Vivaldi")] {
            if Path::new(&format!("/Applications/{app}.app")).exists() {
                found.push(browser);
            }
        }
    } else {
        let table: &[(&str, &[&str])] = &[
            ("chrome", &["google-chrome", "google-chrome-stable"]),
            ("firefox", &["firefox"]),
            ("edge", &["microsoft-edge", "microsoft-edge-stable"]),
            ("brave", &["brave", "brave-browser"]),
            ("opera", &["opera"]),
            ("vivaldi", &["vivaldi", "vivaldi-stable"]),
            ("chromium", &["chromium-browser", "chromium"]),
            ("zen", &["zen-browser", "zen"]),
            ("librewolf", &["librewolf"]),
            ("waterfox", &["waterfox"]),
        ];
        for (browser, bins) in table {
            if which_any(bins) {
                found.push(*browser);
            }
        }
    }
    found
}

/// Pregunta interactiva; EOF/Ctrl-C → "Setup cancelled." y salida 130.
fn prompt(text: &str) -> String {
    match crate::fsutil::read_line(text) {
        Some(line) => line,
        None => {
            out!("\n  Setup cancelled.");
            std::process::exit(report::EXIT_INTERRUPTED);
        }
    }
}

/// Interpreta la elección del menú: número, nombre exacto o prefijo único.
pub fn parse_choice(choice: &str, available: &[&'static str]) -> std::result::Result<&'static str, String> {
    let choice = if choice.trim().is_empty() { "1" } else { choice.trim() };
    if let Ok(idx) = choice.parse::<i64>() {
        if idx >= 1 && (idx as usize) <= available.len() {
            return Ok(available[idx as usize - 1]);
        }
        return Err(format!("  Please enter a number between 1 and {}.", available.len()));
    }
    let name = choice.to_lowercase();
    if let Some(b) = available.iter().find(|b| **b == name) {
        return Ok(b);
    }
    let matches: Vec<&&str> = available.iter().filter(|b| b.starts_with(&name)).collect();
    if matches.len() == 1 {
        return Ok(matches[0]);
    }
    Err(format!("  Unknown browser: {choice}"))
}

pub fn run_interactive_setup() -> Result<PathBuf> {
    let line = "=".repeat(60);
    out!();
    out!("{line}");
    out!("  transcriptex — YouTube Cookie Setup");
    out!("  v{}", env!("CARGO_PKG_VERSION"));
    out!("{line}");
    out!();
    out!("  transcriptex needs YouTube cookies to avoid bot detection");
    out!("  during bulk downloads. This is a one-time setup.");
    out!();
    let available = detect_available_browsers();
    if available.is_empty() {
        out!("  No supported browsers detected.");
        out!();
        print_manual_instructions("your browser");
        return Err(anyhow!("No supported browsers found"));
    }
    out!("  Detected browsers:");
    for (i, b) in available.iter().enumerate() {
        let marker = match *b {
            "firefox" => " (recommended — no DPAPI issues)",
            "chrome" => " (may require closing background processes)",
            _ => "",
        };
        out!("    [{}] {}{marker}", i + 1, browser_label(b));
    }
    out!();
    let selected = loop {
        let choice = prompt("  Select a browser [1]: ");
        match parse_choice(&choice, &available) {
            Ok(b) => break b,
            Err(msg) => out!("{msg}"),
        }
    };
    let label = browser_label(selected);
    if FIREFOX_BASED.contains(&selected) {
        out!();
        out!("  {label} does not need to be closed for cookie extraction.");
        out!();
    } else {
        out!();
        out!("  IMPORTANT: Close all {label} windows.");
        out!("  Background processes will be killed automatically.");
        out!();
        let confirm = prompt("  Ready to continue? [Y/n]: ").trim().to_lowercase();
        if confirm == "n" || confirm == "no" {
            out!("  You can try again later. Run: transcriptex cookies");
            return Err(anyhow!("User cancelled setup"));
        }
    }
    let dest = extract_cookies_from_browser(selected)?;
    out!();
    out!("{line}");
    out!("  Setup complete!");
    out!("{line}");
    out!();
    out!("  Cookies file: {}", dest.display());
    out!("  All transcriptex commands will now use these cookies.");
    out!();
    out!("  To update cookies in the future, run: transcriptex cookies");
    out!("  To use a different cookies file: transcriptex <cmd> --cookies path/to/file");
    out!();
    Ok(dest)
}

fn browser_processes(browser: &str) -> &'static [&'static str] {
    match browser {
        "chrome" => &["chrome.exe", "GoogleChrome.exe"],
        "firefox" => &["firefox.exe"],
        "edge" => &["msedge.exe"],
        "brave" => &["brave.exe"],
        "opera" => &["opera.exe", "launcher.exe"],
        "vivaldi" => &["vivaldi.exe"],
        "chromium" => &["chrome.exe", "chromium.exe"],
        "zen" => &["zen.exe"],
        "librewolf" => &["librewolf.exe"],
        "waterfox" => &["waterfox.exe"],
        _ => &[],
    }
}

/// Windows: mata procesos en segundo plano del navegador (liberan el bloqueo de la base de cookies).
fn kill_browser_processes(browser: &str) -> usize {
    if !cfg!(windows) {
        return 0;
    }
    let mut killed = 0;
    for proc_name in browser_processes(browser) {
        if let Ok(out) = Command::new("taskkill").args(["/F", "/IM", proc_name, "/T"]).stdin(Stdio::null()).output() {
            if out.status.success() {
                killed += String::from_utf8_lossy(&out.stdout).matches("SUCCESS").count();
            }
        }
    }
    if killed > 0 {
        std::thread::sleep(Duration::from_millis(1500));
    }
    killed
}

/// `yt-dlp --cookies-from-browser B --cookies DEST --skip-download ...` con límite de 120 s.
fn extract_via_ytdlp(browser: &str, dest: &Path) -> (bool, String) {
    let bin = match tools::ytdlp(false) {
        Ok(b) => b,
        Err(e) => return (false, format!("{e:#}")),
    };
    let stderr_file = match tempfile::NamedTempFile::new() {
        Ok(f) => f,
        Err(e) => return (false, e.to_string()),
    };
    let child = Command::new(bin)
        .args(["--cookies-from-browser", browser, "--cookies"])
        .arg(dest)
        .args(["--skip-download", "--no-warnings", "--no-check-certificates", "https://www.youtube.com/feed/guidelines"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_file.reopen().map(Stdio::from).unwrap_or(Stdio::null()))
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > Duration::from_secs(120) => {
                let _ = child.kill();
                let _ = child.wait();
                return (false, "yt-dlp timed out after 120 seconds".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return (false, e.to_string()),
        }
    }
    if std::fs::metadata(dest).map(|m| m.len() > 0).unwrap_or(false) {
        return (true, String::new());
    }
    let stderr = std::fs::read_to_string(stderr_file.path()).unwrap_or_default().trim().to_string();
    if stderr.to_lowercase().contains("dpapi") {
        return (false, "Chrome/Edge encrypted the cookies with Windows DPAPI and yt-dlp could not decrypt them. This usually means the browser is still running in the background.\n\nTry again after fully closing the browser, or use Firefox instead (it does not use DPAPI encryption).".into());
    }
    if stderr.is_empty() {
        (false, "yt-dlp returned no cookies".into())
    } else {
        (false, crate::fsutil::take_chars(&stderr, 500))
    }
}

pub fn extract_cookies_from_browser(browser: &str) -> Result<PathBuf> {
    let label = browser_label(browser);
    let dest = cookies_path();
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    out!("\nExtracting cookies from {label}...");
    out!();
    out!("  Method 1: yt-dlp browser extraction...");
    let killed = kill_browser_processes(browser);
    if killed > 0 {
        out!("    Killed {killed} background process(es).");
    }
    // Se exporta a un temporal para no perder las cookies previas si la extracción falla.
    let tmp = dest.with_extension("new.tmp");
    let _ = std::fs::remove_file(&tmp);
    let (ok, error) = extract_via_ytdlp(browser, &tmp);
    if ok {
        std::fs::rename(&tmp, &dest)?;
        out!("    SUCCESS");
        return finalize_cookies(&dest);
    }
    let _ = std::fs::remove_file(&tmp);
    out!("    Failed: {}", crate::fsutil::take_chars(&error, 120));
    out!();
    out!("  Automatic extraction failed.");
    out!();
    print_manual_instructions(&label);
    Err(anyhow!("Could not extract cookies from {label}. Try the manual export method above."))
}

fn finalize_cookies(dest: &Path) -> Result<PathBuf> {
    let before = std::fs::metadata(dest)?.len() as f64 / 1024.0;
    let tmp = dest.with_extension("tmp");
    let kept = filter_essential_cookies(dest, &tmp)?;
    if kept > 0 {
        std::fs::rename(&tmp, dest)?;
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
    let after = std::fs::metadata(dest)?.len() as f64 / 1024.0;
    out!();
    out!("  Cookies saved to: {}", dest.display());
    out!("  Before: {before:.1} KB  |  After: {after:.1} KB  |  Kept: {kept} cookies");
    out!("  These cookies will be used automatically for all transcriptex commands.");
    Ok(dest.to_path_buf())
}

fn print_manual_instructions(label: &str) {
    let line = "=".repeat(60);
    let path = cookies_path();
    out!("{line}");
    out!("  Manual Cookie Export");
    out!("{line}");
    out!();
    out!("  Since automatic extraction from {label} failed,");
    out!("  please export cookies manually:");
    out!();
    out!("  Option A — Browser extension (easiest):");
    out!("    1. Install 'Get cookies.txt LOCALLY' extension:");
    out!("       https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc");
    out!("    2. Open youtube.com and make sure you're logged in");
    out!("    3. Click the extension icon to download cookies.txt");
    out!("    4. Move the file to:");
    out!("       {}", path.display());
    out!();
    out!("  Option B — yt-dlp command line:");
    out!("    yt-dlp --cookies-from-browser {} --cookies \"{}\" --skip-download https://www.youtube.com", label.to_lowercase(), path.display());
    out!();
    out!("  After placing the file, run any transcriptex command.");
    out!("  Cookies will be used automatically.");
    out!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_keeps_only_essential_and_comments() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("c.txt");
        std::fs::write(&src, "# Netscape HTTP Cookie File\n\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tabc\n.youtube.com\tTRUE\t/\tTRUE\t0\tJUNK\tx\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tHSID\ty\nbad line\n").unwrap();
        let dest = tmp.path().join("d.txt");
        assert_eq!(filter_essential_cookies(&src, &dest).unwrap(), 1);
        let out = std::fs::read_to_string(&dest).unwrap();
        assert!(out.contains("\tSID\tabc\n") && !out.contains("JUNK") && out.contains("#HttpOnly_") && !out.contains("bad line"));
    }

    #[test]
    fn menu_choice_parsing() {
        let avail = vec!["chrome", "firefox", "chromium"];
        assert_eq!(parse_choice("", &avail), Ok("chrome"));
        assert_eq!(parse_choice("2", &avail), Ok("firefox"));
        assert_eq!(parse_choice("Firefox", &avail), Ok("firefox"));
        assert_eq!(parse_choice("f", &avail), Ok("firefox"));
        assert_eq!(parse_choice("9", &avail), Err("  Please enter a number between 1 and 3.".into()));
        assert_eq!(parse_choice("chr", &avail), Err("  Unknown browser: chr".into()));
        assert_eq!(browser_label("zen"), "Zen Browser");
    }
}
