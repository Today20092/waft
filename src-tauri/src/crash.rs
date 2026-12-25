//! Ask-first crash reports: a panic leaves a short, redacted note in the app
//! data dir; on the next launch the UI shows it and sends it only on a tap.
//! A clean exit deletes this run's note: a panic in a background task that
//! didn't close the app is not a crash.
//!
//! Beside it, `last-crash.log` keeps the same panics in full (time, thread,
//! backtrace, nothing redacted) for whoever debugs this machine. It is never
//! sent, and a clean exit leaves it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

const FILE: &str = "crash-note.txt";
const LOG: &str = "last-crash.log";

/// Where both files go.
static DIR: OnceLock<PathBuf> = OnceLock::new();
static WROTE: AtomicBool = AtomicBool::new(false);

/// Chains a hook that writes this run's first panic to the note and all of them
/// to the log, once [`set_dir`] has said where. A panic before that leaves neither.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = DIR.get() {
            let first = !WROTE.swap(true, Ordering::SeqCst);
            // A panic while the app starts can come before anything made the folder.
            let _ = std::fs::create_dir_all(dir);
            let _ = log_crash(dir, first, info);
            if !first {
                return previous(info);
            }
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "(no message)".into());
            let at = info.location().map_or_else(
                || "unknown".into(),
                |l| format!("{}:{}", l.file(), l.line()),
            );
            let _ = std::fs::write(dir.join(FILE), note(&message, &at));
        }
        previous(info);
    }));
}

/// The first call wins: on a desktop that is before the app is built, so a
/// failure to start is logged too.
pub fn set_dir(data_dir: &Path) {
    let _ = DIR.set(data_dir.to_owned());
}

/// The first panic of a run replaces the last run's log; later ones follow it,
/// since the first is often the cause.
fn log_crash(dir: &Path, first: bool, info: &std::panic::PanicHookInfo) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(first)
        .append(!first)
        .open(dir.join(LOG))?;
    let thread = std::thread::current();
    write!(
        file,
        "{}\nWaft {} on {} ({}), thread {}\n{info}\n{}\n",
        tauri_plugin_log::TimezoneStrategy::UseUtc.get_now(),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        thread.name().unwrap_or("(unnamed)"),
        std::backtrace::Backtrace::force_capture(),
    )
}

fn note(message: &str, at: &str) -> String {
    let home = std::env::home_dir();
    let home = home.as_deref().and_then(|h| h.to_str());
    let text = format!(
        "Waft {} on {} ({})\nPanic: {message}\nAt: {at}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    redact(&text, home)
}

/// Replaces the home folder with `~` and the path under it with `<path>`, the
/// user's name with `<user>`, and addresses or long keys (node ids, device
/// keys, UUIDs) with placeholders.
pub(crate) fn redact(text: &str, home: Option<&str>) -> String {
    let mut text = text.to_owned();
    let home = home
        .map(|h| h.trim_end_matches(['/', '\\']))
        .filter(|h| h.len() > 1);
    if let Some(home) = home {
        for form in [home.to_owned(), home.replace('\\', "/")] {
            text = text.replace(&form, "~");
        }
        text = strip_home_paths(&text);
    }
    let user = home
        .and_then(|h| h.rsplit(['/', '\\']).next())
        .filter(|u| !u.is_empty());
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for c in text.chars().chain(std::iter::once('\n')) {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_') {
            token.push(c);
            continue;
        }
        out.push_str(&redact_token(&token, user));
        token.clear();
        out.push(c);
    }
    out.pop();
    out
}

/// `~/Documents/tax.pdf` becomes `~/<path>`: file names under home are the
/// user's own. Rust's own folders stay, so a panic in a dependency still says where.
fn strip_home_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('~') {
        // A quoted path runs to its closing quote, spaces and all.
        let quote = rest[..at]
            .chars()
            .last()
            .or_else(|| out.chars().last())
            .filter(|c| matches!(c, '"' | '\''));
        out.push_str(&rest[..=at]);
        rest = &rest[at + 1..];
        let Some(sep) = rest.chars().next().filter(|c| matches!(c, '/' | '\\')) else {
            continue;
        };
        let path = &rest[1..];
        let end = match quote {
            Some(quote) => path.find(quote),
            None => path.find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']' | '>')
            }),
        }
        .unwrap_or(path.len());
        if end == 0 || path.starts_with(".cargo") || path.starts_with(".rustup") {
            continue;
        }
        out.push(sep);
        out.push_str("<path>");
        rest = &path[end..];
    }
    out.push_str(rest);
    out
}

fn redact_token(token: &str, user: Option<&str>) -> String {
    let ipv4 = |s: &str| {
        // One that ends a sentence too.
        let parts: Vec<_> = s.trim_end_matches('.').split('.').collect();
        parts.len() == 4
            && parts
                .iter()
                .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let ipv6 = token.matches(':').count() >= 2
        && token.bytes().any(|b| b.is_ascii_hexdigit())
        && token.bytes().all(|b| b.is_ascii_hexdigit() || b == b':');
    let long_key = token.split(['.', ':']).any(|part| {
        part.len() >= 32
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    });
    if user.is_some_and(|u| token.eq_ignore_ascii_case(u)) {
        "<user>".into()
    } else if token.split(':').any(ipv4) || ipv6 {
        "<address>".into()
    } else if long_key {
        "<key>".into()
    } else {
        token.to_owned()
    }
}

/// On a clean exit (`RunEvent::Exit`, which the tray's Quit also reaches),
/// deletes the note this run wrote. A note from an earlier run stays for the prompt.
pub fn clean_exit() {
    if WROTE.load(Ordering::SeqCst) {
        dismiss_crash();
    }
}

/// The crash note from the last run, exactly as it would be sent; `None` if
/// the last run didn't crash.
#[tauri::command]
#[specta::specta]
pub fn pending_crash() -> Option<String> {
    std::fs::read_to_string(DIR.get()?.join(FILE)).ok()
}

/// Deletes the crash note, sent or not.
#[tauri::command]
#[specta::specta]
pub fn dismiss_crash() {
    if let Some(dir) = DIR.get() {
        let _ = std::fs::remove_file(dir.join(FILE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panics_leave_a_dated_log_that_a_clean_exit_keeps() {
        // Not there yet, as on a first launch that fails.
        let dir = std::env::temp_dir().join(format!("waft-crash-{}/data", std::process::id()));
        let panic = |text: &'static str| {
            std::thread::Builder::new()
                .name("worker".into())
                .spawn(move || panic!("{text}"))
                .unwrap()
                .join()
                .unwrap_err();
        };
        set_dir(&dir);
        install();
        panic("the cause");
        panic("the fallout");

        assert!(pending_crash().unwrap().contains("the cause"));
        clean_exit();
        assert_eq!(pending_crash(), None);

        let log = std::fs::read_to_string(dir.join(LOG)).unwrap();
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
        let year = log.get(..4).and_then(|y| y.parse::<u32>().ok());
        assert!(year.is_some_and(|y| y >= 2026), "no date first:\n{log}");
        assert!(log.contains("thread worker"), "{log}");
        assert!(log.contains("crash.rs:"), "no location:\n{log}");
        assert!(log.find("the cause") < log.find("the fallout"), "{log}");
    }

    #[test]
    fn redacts_home_user_addresses_and_keys() {
        let text = "Panic: can't open C:\\Users\\sam\\Downloads\\x.txt or \
                    C:/Users/sam/a, same user Sam, peer 192.168.1.20:4433 [fe80::1:2] \
                    [::ffff:10.0.0.7]:80 node 5d1f0c3a9b7e4f2a8c6d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d\n\
                    At: crates/waft-core/src/transfer.rs:120\n";
        let out = redact(text, Some("C:\\Users\\sam"));
        assert_eq!(
            out,
            "Panic: can't open ~\\<path> or ~/<path>, same user <user>, peer <address> \
             [<address>] [<address>]:80 node <key>\nAt: crates/waft-core/src/transfer.rs:120\n"
        );
    }

    #[test]
    fn a_home_with_a_trailing_slash_still_names_the_user() {
        let out = redact("Panic: /home/sam/x for sam\n", Some("/home/sam/"));
        assert_eq!(out, "Panic: ~/<path> for <user>\n");
    }

    #[test]
    fn redacts_file_names_under_home_and_dashed_keys() {
        let text = "Panic: open \"/home/sam/Tax Return.pdf\" (~/notes.md), \
                    token dGhpc19pc19hX3NlY3JldF9rZXlfdmFsdWVfMTIz-_x9 \
                    id 123e4567-e89b-12d3-a456-426614174000 in waft-core\n\
                    At: /home/sam/.cargo/registry/src/x/lib.rs:7\n";
        let out = redact(text, Some("/home/sam"));
        assert_eq!(
            out,
            "Panic: open \"~/<path>\" (~/<path>), token <key> id <key> in waft-core\n\
             At: ~/.cargo/registry/src/x/lib.rs:7\n"
        );
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        let text = "Waft 0.8.0 on windows (x86_64)\nPanic: index out of bounds: 3\n";
        assert_eq!(redact(text, None), text);
    }
}
