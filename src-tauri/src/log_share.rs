//! Share log (issue #540): the newest part of the app's log, safe to hand to
//! someone. The UI shows this exact text and shares nothing else.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use tauri::Manager;
use waft_core::CoreError;

/// How much of the log file's end is read: a warning that repeats all day
/// folds into one line, so more is read than is shared.
const READ: u64 = 1024 * 1024;
/// How much is shared. The share sheet hands text over in one Binder
/// transaction, which holds 1 MB and carries it several times over.
const SHARED: usize = 32 * 1024;

/// The recent log, redacted, under a line naming this version and system.
#[tauri::command]
#[specta::specta]
pub async fn recent_log(app: tauri::AppHandle) -> Result<String, CoreError> {
    let failed = |e: &dyn std::fmt::Display| CoreError::Platform {
        reason: e.to_string(),
    };
    // The plugin names its file after the app (`logging` in lib.rs).
    let file = format!("{}.log", app.package_info().name);
    let path = app.path().app_log_dir().map_err(|e| failed(&e))?.join(file);
    let home = std::env::home_dir();
    tauri::async_runtime::spawn_blocking(move || {
        let log = tail(&path)?;
        Ok(format!(
            "Waft {} on {} ({})\n{}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            shareable(&log, home.as_deref().and_then(Path::to_str)),
        ))
    })
    .await
    .map_err(|e| failed(&e))?
    .map_err(|e: std::io::Error| failed(&e))
}

fn tail(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(READ)))?;
    let mut bytes = Vec::new();
    file.take(READ).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The newest [`SHARED`] bytes of `log` that may leave the device: no Debug or
/// Trace entry (a debug build logs whole events, with names, files and links),
/// no path, user name, address or key, and a repeated entry once, with its count.
fn shareable(log: &str, home: Option<&str>) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut last = String::new();
    let mut repeats = 0;
    // The first line may be cut off: nothing is kept until an entry starts.
    let mut keep = false;
    for line in log.lines() {
        let (stamp, text) = match entry(line) {
            Some((stamp, level, text)) => {
                keep = !matches!(level, "DEBUG" | "TRACE");
                (stamp, text)
            }
            // A backtrace or another line of the entry above.
            None => ("", line),
        };
        if !keep {
            continue;
        }
        if !stamp.is_empty() && text == last {
            repeats += 1;
            continue;
        }
        note_repeats(&mut lines, &mut repeats);
        // Only an entry can repeat: one with more lines is never folded.
        last = if stamp.is_empty() { "" } else { text }.to_owned();
        let text = crate::crash::redact(&strip_paths(text), home);
        lines.push(format!("{stamp}{text}"));
    }
    note_repeats(&mut lines, &mut repeats);

    let mut size = 0;
    let fits = lines
        .iter()
        .rev()
        .take_while(|line| {
            size += line.len() + 1;
            size <= SHARED
        })
        .count();
    lines[lines.len() - fits..].join("\n")
}

fn note_repeats(lines: &mut Vec<String>, repeats: &mut usize) {
    if *repeats > 0 {
        lines.push(format!("  (repeated {repeats} more times)"));
        *repeats = 0;
    }
}

/// Splits the line that starts an entry ("2026-12-24 9:55:01.89 -05:00:00 WARN
/// target: message") into its timestamp, its level, and the level onwards.
fn entry(line: &str) -> Option<(&str, &str, &str)> {
    let mut at = 0;
    for _ in 0..3 {
        let part = line[at..].split(' ').next()?;
        let stamp = |b: u8| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b':' | b'.');
        if part.is_empty() || !part.bytes().all(stamp) {
            return None;
        }
        at += part.len() + 1;
        line.get(at..)?;
    }
    let (stamp, text) = line.split_at(at);
    let level = text.split(' ').next()?;
    matches!(level, "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE").then_some((stamp, level, text))
}

/// Replaces every absolute path and file link with `<path>`: file names are
/// the user's own. A path can hold spaces, so a quoted one runs to the last
/// such quote and a bare one to the next ": " or the end of the line. Rust's
/// own source paths stay, so a panic still says where.
fn strip_paths(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    let mut before = None;
    while let Some(c) = rest.chars().next() {
        if !starts_path(before, rest) {
            out.push(c);
            before = Some(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let word = rest.split(char::is_whitespace).next().unwrap_or(rest);
        let slashes = word.replace('\\', "/");
        let source = ["/.cargo/", "/.rustup/", "/rustc/"];
        let end = if source.iter().any(|dir| slashes.contains(dir)) {
            out.push_str(word);
            word.len()
        } else {
            out.push_str("<path>");
            match before {
                Some(quote @ ('"' | '\'' | '`')) => rest.rfind(quote),
                _ => rest.find(": "),
            }
            .unwrap_or(rest.len())
        };
        rest = &rest[end..];
        before = Some('>');
    }
    out
}

fn starts_path(before: Option<char>, rest: &str) -> bool {
    // Inside a word, a URL or a path that was let through.
    if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '/' | '\\' | '.' | '>')) {
        return false;
    }
    let bytes = rest.as_bytes();
    let slash = |i: usize| matches!(bytes.get(i), Some(b'/' | b'\\'));
    rest.starts_with("content://")
        || rest.starts_with("file://")
        || rest.starts_with("\\\\")
        || (bytes[0] == b'~' && slash(1))
        || (bytes[0].is_ascii_alphabetic() && bytes.get(1) == Some(&b':') && slash(2))
        || (bytes[0] == b'/' && !slash(1) && rest[1..].starts_with(|c: char| !c.is_whitespace()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2026-12-24 9:55:01.8927 -05:00:00 ";

    #[test]
    fn a_shared_log_holds_no_files_keys_addresses_or_debug_events() {
        let key = "5d1f0c3a9b7e4f2a8c6d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d";
        let log = format!(
            "cut off, about Secret.pdf\n\
             {AT}INFO  waft_lib: started as device {key}\n\
             {AT}DEBUG waft_lib::events: Offer {{ name: \"Secret.pdf\" }}\n\
             Secret.pdf, the event's second line\n\
             {AT}WARN  a: no space in /storage/emulated/0/Secret plan.pdf: os error 28\n\
             {AT}WARN  b: can't open \"D:\\\\My files\\\\Secret.pdf\" at 192.168.1.20:4433\n\
             {AT}WARN  c: gone: content://media/external/downloads/Secret 7\n\
             {AT}INFO  d: relay https://use1.relay.n0.iroh.link./ and 10.0.0.7.\n"
        );
        assert_eq!(
            shareable(&log, None),
            format!(
                "{AT}INFO  waft_lib: started as device <key>\n\
                 {AT}WARN  a: no space in <path>: os error 28\n\
                 {AT}WARN  b: can't open \"<path>\" at <address>\n\
                 {AT}WARN  c: gone: <path>\n\
                 {AT}INFO  d: relay https://use1.relay.n0.iroh.link./ and <address>"
            )
        );
    }

    #[test]
    fn a_panic_keeps_its_backtrace_and_source_paths() {
        let log = format!(
            "{AT}ERROR waft_lib: panic: panicked at /home/sam/.cargo/registry/src/x/lib.rs:7:1:\n\
             can't read ~/Tax Return.pdf\n   \
             0: waft_core::blobs::open\n"
        );
        assert_eq!(
            shareable(&log, Some("/home/sam")),
            format!(
                "{AT}ERROR waft_lib: panic: panicked at ~/.cargo/registry/src/x/lib.rs:7:1:\n\
                 can't read <path>\n   \
                 0: waft_core::blobs::open"
            )
        );
    }

    #[test]
    fn a_repeated_entry_shows_once_and_the_newest_part_fits() {
        let log = format!("{AT}WARN  a: refused\n").repeat(4) + &format!("{AT}INFO  b: end\n");
        assert_eq!(
            shareable(&log, None),
            format!("{AT}WARN  a: refused\n  (repeated 3 more times)\n{AT}INFO  b: end")
        );

        let long: String = (0..2000)
            .map(|i| format!("{AT}INFO  a: line {i}\n"))
            .collect();
        let out = shareable(&long, None);
        assert!(out.len() <= SHARED && out.len() > SHARED - 100);
        assert!(out.starts_with(AT) && out.ends_with("line 1999"));
        assert_eq!(shareable("", None), "");
    }
}
