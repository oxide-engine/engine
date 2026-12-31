//! The clock. On the desktop it is the one of the standard library, the same types; in a
//! browser, where that one panics, it is `performance.now()` and `Date.now()` with the same
//! methods. Bevy's `Time` uses the same.

#[cfg(not(target_arch = "wasm32"))]
pub use std::time::{Duration, Instant, SystemTime, SystemTimeError, UNIX_EPOCH};
#[cfg(target_arch = "wasm32")]
pub use web_time::{Duration, Instant, SystemTime, SystemTimeError, UNIX_EPOCH};

/// The date and the time that the clock on the wall shows, for names of files and reports. In a
/// browser they are those of Greenwich.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u32,
    /// From 1.
    pub month: u32,
    /// From 1.
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    #[cfg(windows)]
    pub fn now() -> Self {
        // SAFETY: GetLocalTime has no preconditions.
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let [year, month, day, hour, minute, second] = [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(u32::from);
        Self { year, month, day, hour, minute, second }
    }

    #[cfg(unix)]
    pub fn now() -> Self {
        let seconds = since_1970();
        // SAFETY: both pointers are to values of ours, and all zeros is a valid `tm`.
        let t = unsafe {
            let mut t: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&(seconds as libc::time_t), &mut t).is_null() {
                return Self::of_greenwich(seconds);
            }
            t
        };
        let [year, month, day, hour, minute, second] = [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec].map(|value| value as u32);
        Self { year, month, day, hour, minute, second }
    }

    #[cfg(not(any(windows, unix)))]
    pub fn now() -> Self {
        Self::of_greenwich(since_1970())
    }

    #[cfg(any(test, not(windows)))]
    fn of_greenwich(seconds: u64) -> Self {
        let (days, time) = (seconds / 86_400, (seconds % 86_400) as u32);
        // Days from the civil calendar (Howard Hinnant's algorithm), counted from 1 March 0000.
        let z = days + 719_468;
        let era = z / 146_097;
        let day_of_era = z % 146_097;
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted = (5 * day_of_year + 2) / 153;
        let day = (day_of_year - (153 * shifted + 2) / 5 + 1) as u32;
        let month = if shifted < 10 { shifted + 3 } else { shifted - 9 } as u32;
        let year = (year_of_era + era * 400) as u32 + u32::from(month <= 2);
        Self { year, month, day, hour: time / 3600, minute: time / 60 % 60, second: time % 60 }
    }
}

#[cfg(not(windows))]
fn since_1970() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_of_greenwich() {
        let at = |seconds| {
            let t = LocalTime::of_greenwich(seconds);
            [t.year, t.month, t.day, t.hour, t.minute, t.second]
        };
        assert_eq!(at(0), [1970, 1, 1, 0, 0, 0]);
        assert_eq!(at(951_782_399), [2000, 2, 28, 23, 59, 59]);
        assert_eq!(at(951_782_400), [2000, 2, 29, 0, 0, 0]);
        assert_eq!(at(1_798_761_599), [2026, 12, 31, 23, 59, 59]);
    }

    #[test]
    fn the_local_time_is_near_the_one_of_greenwich() {
        let days = |t: LocalTime| t.year * 372 + t.month * 31 + t.day;
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let (here, there) = (LocalTime::now(), LocalTime::of_greenwich(seconds));
        // Between the last day of a month and the first of the next there are up to four.
        assert!(days(here).abs_diff(days(there)) <= 4, "{here:?}, {there:?}");
        assert!((1..=12).contains(&here.month) && (1..=31).contains(&here.day) && here.hour < 24);
    }

    /// The clock of the standard library panics in a browser, and the compiler does not say so.
    #[test]
    fn the_runtime_asks_this_clock() {
        /// One is only on Windows, the others are tests.
        const NOT_IN_A_BROWSER: [&str; 2] = ["spout.rs", "tests.rs"];
        fn look(folder: &std::path::Path, wrong: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    look(&path, wrong);
                } else if path.extension().is_some_and(|extension| extension == "rs") && !NOT_IN_A_BROWSER.iter().any(|name| path.ends_with(name)) {
                    let text = std::fs::read_to_string(&path).unwrap();
                    // What follows is tests, which a browser does not run.
                    let code = text.split("#[cfg(test)]").next().unwrap_or_default();
                    let asks = |line: &&str| line.contains("std::time::") && (line.contains("Instant") || line.contains("SystemTime::now"));
                    wrong.extend(code.lines().filter(asks).map(|line| format!("{}: {}", path.display(), line.trim())));
                }
            }
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut wrong = Vec::new();
        for name in ["animation", "audio", "gameplay", "live", "net", "physics", "remote", "render", "runtime", "terrain", "ui", "water"] {
            look(&crates.join(format!("oxide_{name}/src")), &mut wrong);
        }
        assert!(wrong.is_empty(), "use oxide_platform::time:\n{}", wrong.join("\n"));
    }
}
