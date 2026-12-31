//! Log files, for now: while playback troubles are being looked into, Glass keeps
//! what it and its player (librespot) say in a file per day, so that when something
//! stops there is something to read afterwards. (Before this nothing was kept: what
//! the app printed went nowhere unless it was started from a terminal.)
//!
//! To conserve space: a file per day, `KEEP_DAYS` days kept (older ones are removed
//! when Glass starts and when the day changes), and at most `DAY_LIMIT` bytes a day.
//! Times are UTC. Nothing here leaves the device.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Today's file and the two days' before it.
pub const KEEP_DAYS: u64 = 3;
/// A day's file stops growing here (something logging in a loop mustn't fill the disk).
const DAY_LIMIT: u64 = 5 * 1024 * 1024;

const PREFIX: &str = "glass-";
const SUFFIX: &str = ".log";

/// What goes in the file: warnings and errors from everywhere, and what Glass and
/// librespot say they're doing (songs loading, devices, reconnecting). Not the notes
/// the tag reader makes about every local file it reads, nor the decoder's about
/// every stretch of a file it can't read (20,000 lines in five minutes, on a phone
/// whose songs all came without their keys: the player's own line says it once).
fn wanted(level: log::Level, target: &str) -> bool {
    if target.starts_with("lofty") || target.starts_with("symphonia") {
        return level <= log::Level::Error;
    }
    level <= log::Level::Warn || (level <= log::Level::Info && (target.starts_with("glass") || target.starts_with("librespot") || target.starts_with("rustify")))
}

/// Days since 1970-01-01 as (year, month, day).
fn date(days: u64) -> (i64, u32, u32) {
    // Howard Hinnant's `civil_from_days`.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn file_name(days: u64) -> String {
    let (y, m, d) = date(days);
    format!("{PREFIX}{y:04}-{m:02}-{d:02}{SUFFIX}")
}

/// The day a log file is for, from its name (anything else in the folder is left alone).
fn day_of(name: &str) -> Option<u64> {
    let mut parts = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?.split('-');
    let (y, m, d): (i64, u32, u32) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Hinnant's `days_from_civil`.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    u64::try_from(era * 146_097 + doe - 719_468).ok()
}

/// Removes the log files for days before the last `KEEP_DAYS`.
fn prune(dir: &Path, today: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if let Some(day) = e.file_name().to_str().and_then(day_of)
            && day + KEEP_DAYS <= today
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

struct Open {
    day: u64,
    file: File,
    written: u64,
}

/// The files. A line that can't be written (no space, no folder) is dropped: logging
/// never gets in the app's way.
pub struct Files {
    dir: PathBuf,
    open: Mutex<Option<Open>>,
}

impl Files {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, open: Mutex::new(None) }
    }

    fn line(&self, now: SystemTime, level: log::Level, target: &str, text: &dyn std::fmt::Display) {
        let secs = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let (day, of_day) = (secs / 86_400, secs % 86_400);
        let Ok(mut open) = self.open.lock() else { return };
        if open.as_ref().is_none_or(|o| o.day != day) {
            let _ = std::fs::create_dir_all(&self.dir);
            prune(&self.dir, day);
            let path = self.dir.join(file_name(day));
            *open = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok().map(|file| Open { day, written: file.metadata().map(|m| m.len()).unwrap_or(0), file });
        }
        let Some(o) = open.as_mut() else { return };
        if o.written >= DAY_LIMIT {
            return;
        }
        let mut line = format!("{:02}:{:02}:{:02} {level:<5} {target}: {text}\n", of_day / 3600, of_day / 60 % 60, of_day % 60);
        if o.written + line.len() as u64 >= DAY_LIMIT {
            line.push_str("(that's all for today: this day's log is full)\n");
            o.written = DAY_LIMIT;
        } else {
            o.written += line.len() as u64;
        }
        let _ = o.file.write_all(line.as_bytes());
    }
}

/// The app's logger: what it had (`also`, which prints as before) and the files.
struct Both {
    also: Box<dyn log::Log>,
    files: Files,
}

impl log::Log for Both {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.also.enabled(m) || wanted(m.level(), m.target())
    }

    fn log(&self, r: &log::Record) {
        if self.also.enabled(r.metadata()) {
            self.also.log(r);
        }
        if wanted(r.level(), r.target()) {
            self.files.line(SystemTime::now(), r.level(), r.target(), r.args());
        }
    }

    fn flush(&self) {
        self.also.flush();
    }
}

/// Makes `also` plus the log files in `dir` the app's logger (once, at start), and has
/// a panic leave its message in the log before the app goes down.
pub fn install(dir: PathBuf, also: Box<dyn log::Log>, also_level: log::LevelFilter) {
    let files = Files::new(dir);
    // (Leaked rather than `set_boxed_logger`: the iOS core's `log` has no `std` feature.)
    if log::set_logger(Box::leak(Box::new(Both { also, files }))).is_err() {
        return;
    }
    log::set_max_level(also_level.max(log::LevelFilter::Info));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(target: "glass::panic", "{info}");
        before(info);
    }));
    log::info!(target: "glass", "Glass {} started ({} {}); times here are UTC", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(day: u64, secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(day * 86_400 + secs)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn days_and_file_names() {
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(date(19_723), (2024, 1, 1));
        assert_eq!(date(19_782), (2024, 2, 29), "a leap day");
        assert_eq!(file_name(19_723), "glass-2024-01-01.log");
        for day in [0, 59, 365, 11_016, 19_723, 19_782, 20_786, 47_482] {
            assert_eq!(day_of(&file_name(day)), Some(day), "{}", file_name(day));
        }
        for other in ["glass.log", "glass-2024-01.log", "glass-2024-13-01.log", "glass-2024-01-01.txt", "notes-2024-01-01.log", "glass-2024-01-01-2.log"] {
            assert_eq!(day_of(other), None, "{other}");
        }
    }

    #[test]
    fn what_is_kept() {
        use log::Level::*;
        assert!(wanted(Warn, "hyper::client") && wanted(Error, "anything"));
        assert!(wanted(Info, "glass::app") && wanted(Info, "librespot_connect::spirc") && wanted(Info, "librespot_playback::player"));
        assert!(!wanted(Info, "hyper::client"), "other libraries only when something's wrong");
        assert!(!wanted(Debug, "glass::app") && !wanted(Trace, "librespot_core::session"));
        assert!(!wanted(Warn, "lofty::mpeg::properties"), "the tag reader notes something about every other file");
        assert!(!wanted(Warn, "symphonia_bundle_mp3::demuxer") && wanted(Error, "symphonia_core::probe"), "and the decoder, about every bit it skips");
    }

    #[test]
    fn a_file_a_day_and_old_days_go() {
        let dir = crate::config::test_dir("logs-days");
        let _ = std::fs::remove_dir_all(&dir);
        let files = Files::new(dir.clone());
        files.line(at(20_000, 3_723), log::Level::Warn, "glass::engine", &"first");
        files.line(at(20_000, 86_399), log::Level::Info, "glass", &format_args!("second {}", 2));
        assert_eq!(names(&dir), ["glass-2024-10-04.log"]);
        assert_eq!(std::fs::read_to_string(dir.join("glass-2024-10-04.log")).unwrap(), "01:02:03 WARN  glass::engine: first\n23:59:59 INFO  glass: second 2\n");

        // The days go by: three are kept. What isn't a log file stays.
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        for day in 20_001..=20_004 {
            files.line(at(day, 60), log::Level::Warn, "glass", &"another day");
            let kept: Vec<String> = (day.saturating_sub(KEEP_DAYS - 1).max(20_000)..=day).map(file_name).chain(["notes.txt".to_string()]).collect();
            assert_eq!(names(&dir), kept, "after day {day}");
        }
        assert_eq!(names(&dir), ["glass-2024-10-06.log", "glass-2024-10-07.log", "glass-2024-10-08.log", "notes.txt"]);

        // Opened again (the app restarted) long after: the old days go, and today's file is added to.
        let again = Files::new(dir.clone());
        again.line(at(20_020, 0), log::Level::Warn, "glass", &"back");
        again.line(at(20_020, 1), log::Level::Warn, "glass", &"still here");
        assert_eq!(names(&dir), ["glass-2024-10-24.log", "notes.txt"]);
        let reopened = Files::new(dir.clone());
        reopened.line(at(20_020, 2), log::Level::Warn, "glass", &"restarted");
        assert_eq!(std::fs::read_to_string(dir.join("glass-2024-10-24.log")).unwrap().lines().count(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The logger the app installs: what was printed before still is, by its own
    /// rules, and the files get theirs.
    #[test]
    fn printed_as_before_and_kept_in_the_files() {
        use log::Log as _;
        use std::sync::Arc;
        struct Printed(Arc<Mutex<Vec<String>>>);
        impl log::Log for Printed {
            fn enabled(&self, m: &log::Metadata) -> bool {
                m.level() <= log::Level::Warn
            }
            fn log(&self, r: &log::Record) {
                self.0.lock().unwrap().push(r.args().to_string());
            }
            fn flush(&self) {}
        }
        let dir = crate::config::test_dir("logs-both");
        let _ = std::fs::remove_dir_all(&dir);
        let printed = Arc::new(Mutex::new(Vec::new()));
        let both = Both { also: Box::new(Printed(printed.clone())), files: Files::new(dir.clone()) };
        let say = |level, target: &str, text: &str| both.log(&log::Record::builder().level(level).target(target).args(format_args!("{text}")).build());
        say(log::Level::Info, "glass::engine", "player: Playing");
        say(log::Level::Warn, "glass::api", "GET /me: timeout");
        say(log::Level::Warn, "lofty::id3", "a tag");
        say(log::Level::Debug, "glass::app", "noise");
        assert_eq!(*printed.lock().unwrap(), ["GET /me: timeout", "a tag"], "the terminal shows what it did before");
        let kept = std::fs::read_to_string(std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path()).unwrap();
        let kept: Vec<&str> = kept.lines().map(|l| l.split_once(' ').unwrap().1).collect();
        assert_eq!(kept, ["INFO  glass::engine: player: Playing", "WARN  glass::api: GET /me: timeout"]);
        assert!(both.enabled(&log::Metadata::builder().level(log::Level::Info).target("librespot_connect::spirc").build()));
        assert!(!both.enabled(&log::Metadata::builder().level(log::Level::Debug).target("glass").build()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_day_has_a_size_limit() {
        let dir = crate::config::test_dir("logs-limit");
        let _ = std::fs::remove_dir_all(&dir);
        let files = Files::new(dir.clone());
        let long = "x".repeat(64 * 1024);
        for _ in 0..200 {
            files.line(at(20_000, 0), log::Level::Warn, "glass", &long);
        }
        let path = dir.join(file_name(20_000));
        let size = std::fs::metadata(&path).unwrap().len();
        let slack = 64 * 1024 + 128;
        assert!((DAY_LIMIT - slack..=DAY_LIMIT + slack).contains(&size), "{size}");
        assert!(std::fs::read_to_string(&path).unwrap().ends_with("this day's log is full)\n"));
        // Tomorrow is another day.
        files.line(at(20_001, 0), log::Level::Warn, "glass", &"new day");
        assert!(std::fs::read_to_string(dir.join(file_name(20_001))).unwrap().contains("new day"));
        // And a restart on a full day stays quiet.
        let again = Files::new(dir.clone());
        again.line(at(20_000, 5), log::Level::Warn, "glass", &"more");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
