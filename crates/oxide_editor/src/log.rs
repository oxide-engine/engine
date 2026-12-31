//! The Output Log lines: those of the game (stdout/stderr) and those
//! of the editor itself.

use crate::game_process::Stream;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Game,
    Editor,
    /// A separating line: another project, the start and the end of the package.
    Divider,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub level: Level,
    pub source: Source,
    /// Local date and time, `2026-12-02 13:37:20.040`: when the game wrote the
    /// line, or when it arrived if the line does not say.
    pub time: String,
    /// The line without its time.
    pub text: String,
}

/// How many lines the console keeps before discarding the oldest.
const CAPACITY: usize = 10_000;

#[derive(Default)]
pub struct LogBuffer {
    entries: VecDeque<LogEntry>,
    /// Grows with every line added, even when the old ones are discarded:
    /// the console uses it to know whether it must scroll to the bottom.
    revision: u64,
    /// Warnings and errors arrived since startup (they do not drop with `clear`): the
    /// Output Log button compares them with those already seen.
    warnings: u64,
    errors: u64,
    /// Inside a known harmless message (see [`KNOWN_NOISE`]): its continuation
    /// lines are skipped until the next line with the time.
    muting: bool,
    /// Known messages already hidden, for the note shown only once.
    muted: u64,
    /// Its lines also go in the log file of the session (`log_files`), those
    /// of the editor under this name.
    file_source: Option<&'static str>,
}

/// Known Vulkan validation layer warnings that do not depend on the game:
/// wgpu-hal creates the window swapchain with a mutable format (for
/// the sRGB view) and the layer complains about the image usages that format
/// does not support. Bevy only asks for RENDER_ATTACHMENT: there is nothing to
/// fix here, and the message repeats at every resize.
const KNOWN_NOISE: &[&str] = &["VUID-VkSwapchainCreateInfoKHR-imageFormat-01778"];

/// A Bevy log line begins with the time (`2026-12-02T13:37:20…`).
fn starts_with_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 11 && bytes[..4].iter().all(u8::is_ascii_digit) && bytes[4] == b'-' && bytes[10] == b'T'
}

/// `ERROR module::sub: text` → `text`.
fn message(text: &str) -> &str {
    match without_level(text) {
        Some(rest) => rest.split_once(": ").map_or(rest, |(_, message)| message),
        None => text,
    }
}

/// `WARN module: text` → `module: text`; `None` without a level.
pub fn without_level(text: &str) -> Option<&str> {
    let (word, rest) = text.split_once(' ')?;
    matches!(word, "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR").then(|| rest.trim_start())
}

/// Takes the time off a Bevy log line: the time as local time, and the rest.
fn split_time(text: &str, offset_minutes: i64) -> Option<(String, &str)> {
    if !starts_with_timestamp(text) {
        return None;
    }
    let (stamp, rest) = text.split_once(' ')?;
    Some((utc_to_local(stamp, offset_minutes)?, rest.trim_start()))
}

/// `2026-12-02T13:37:20.040375Z` → `2026-12-02 14:37:20.040` an hour ahead of UTC.
fn utc_to_local(stamp: &str, offset_minutes: i64) -> Option<String> {
    let (date, time) = stamp.strip_suffix('Z')?.split_once('T')?;
    let mut date = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (date.next()??, date.next()??, date.next()??);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut clock = clock.splitn(3, ':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    let millis = format!("{:0<3}", fraction.get(..3).unwrap_or(fraction));
    let minutes = days_from_civil(year, month, day) * 1440 + hour * 60 + minute + offset_minutes;
    let (year, month, day) = civil_from_days(minutes.div_euclid(1440));
    let of_day = minutes.rem_euclid(1440);
    Some(format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{second:02}.{millis}", of_day / 60, of_day % 60))
}

/// Days since 1970-01-01 of a date, with the year that starts in March so
/// that the leap day comes last (Howard Hinnant's algorithms).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year + era * 400 + i64::from(month <= 2), month, of_year - (153 * shifted + 2) / 5 + 1)
}

impl LogBuffer {
    /// A log whose lines are also written on disk while a project is open.
    pub fn on_disk(source: &'static str) -> Self {
        Self { file_source: Some(source), ..Self::default() }
    }

    pub fn push(&mut self, entry: LogEntry) {
        let written = self.file_source.map_or(Ok(()), |source| crate::log_files::write(source, &entry));
        match entry.level {
            Level::Warn => self.warnings += 1,
            Level::Error => self.errors += 1,
            _ => {}
        }
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
        self.revision += 1;
        // The file is closed by now: this line is only in the Output Log.
        if let Err(error) = written {
            self.editor(Level::Warn, crate::i18n::trf("The log file stops here: {error}", &[("error", &error)]));
        }
    }

    /// The last game errors, without time and module.
    pub fn last_problems(&self, count: usize) -> Vec<String> {
        let mut lines: Vec<String> = self
            .entries
            .iter()
            .rev()
            .take(400)
            .filter(|entry| entry.level == Level::Error)
            .take(count)
            .map(|entry| message(&entry.text).to_owned())
            .collect();
        lines.reverse();
        lines
    }

    /// `(warnings, errors)` since startup.
    pub fn problem_counts(&self) -> (u64, u64) {
        (self.warnings, self.errors)
    }

    pub fn push_game_line(&mut self, stream: Stream, raw: &str) {
        self.push_line_of(None, stream, raw);
    }

    /// A line of the game of another player, when several of them play: it says whose it is.
    pub fn push_player_line(&mut self, player: u32, stream: Stream, raw: &str) {
        self.push_line_of(Some(player), stream, raw);
    }

    fn push_line_of(&mut self, player: Option<u32>, stream: Stream, raw: &str) {
        let text = strip_ansi(raw);
        if text.trim().is_empty() {
            return;
        }
        if KNOWN_NOISE.iter().any(|noise| text.contains(noise)) && (starts_with_timestamp(&text) || self.muting) {
            self.muting = true;
            self.muted += 1;
            if self.muted == 1 {
                self.editor(
                    Level::Info,
                    "Vulkan validation warning VUID-VkSwapchainCreateInfoKHR-imageFormat-01778 (wgpu swapchain, harmless) hidden from the Output Log",
                );
            }
            return;
        }
        if self.muting {
            if !starts_with_timestamp(&text) {
                return;
            }
            self.muting = false;
        }
        let level = parse_level(&text).unwrap_or(match stream {
            Stream::Stdout => Level::Info,
            // On stderr also end up panics and Windows messages.
            Stream::Stderr => Level::Warn,
        });
        let (time, text) = match split_time(&text, crate::win32::local_offset_minutes()) {
            Some((time, rest)) => (time, rest.to_owned()),
            None => (crate::win32::local_time_text(), text),
        };
        let text = player.map_or(text.clone(), |player| format!("[Player {player}] {text}"));
        self.push(LogEntry { level, source: Source::Game, time, text });
    }

    pub fn editor(&mut self, level: Level, text: impl Into<String>) {
        self.push(LogEntry {
            level,
            source: Source::Editor,
            time: crate::win32::local_time_text(),
            text: text.into(),
        });
    }

    /// A separator line, of the color of `level`.
    pub fn divider(&mut self, level: Level, text: impl Into<String>) {
        self.push(LogEntry { level, source: Source::Divider, time: crate::win32::local_time_text(), text: text.into() });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.revision += 1;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> impl Iterator<Item = &LogEntry> {
        self.entries.iter()
    }

    pub fn get(&self, index: usize) -> Option<&LogEntry> {
        self.entries.get(index)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// Removes the ANSI escape sequences (colors) from the text.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // The parameters end with a letter.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The level of a `tracing` line (`2026-12-01T10:00:00Z  WARN module: text`).
pub fn parse_level(text: &str) -> Option<Level> {
    text.split_whitespace().take(3).find_map(|word| match word {
        "TRACE" => Some(Level::Trace),
        "DEBUG" => Some(Level::Debug),
        "INFO" => Some(Level::Info),
        "WARN" => Some(Level::Warn),
        "ERROR" => Some(Level::Error),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_swapchain_warning_is_hidden_once() {
        let mut log = LogBuffer::default();
        for _ in 0..2 {
            log.push_game_line(Stream::Stderr, "2026-12-02T13:37:20.040375Z ERROR wgpu_hal::vulkan::instance: VALIDATION [VUID-VkSwapchainCreateInfoKHR-imageFormat-01778 (0xc036022f)]");
            log.push_game_line(Stream::Stderr, "        vkCreateSwapchainKHR(): pCreateInfo->imageArrayLayers (1) is greater than the maximum");
            log.push_game_line(Stream::Stderr, "The Vulkan spec states: ... (https://docs.vulkan.org/#VUID-VkSwapchainCreateInfoKHR-imageFormat-01778)");
        }
        log.push_game_line(Stream::Stdout, "2026-12-02T13:37:21.000000Z  INFO oxide_gameplay::nav: ready");
        let texts: Vec<_> = (0..log.len()).map(|i| log.get(i).unwrap().source).collect();
        assert_eq!(texts, vec![Source::Editor, Source::Game]);
    }

    #[test]
    fn strips_ansi_colors() {
        assert_eq!(strip_ansi("\u{1b}[2mnow\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m x"), "now  WARN x");
    }

    #[test]
    fn the_time_of_the_game_becomes_local() {
        let local = |stamp, offset| utc_to_local(stamp, offset);
        assert_eq!(local("2026-12-02T13:37:20.040375Z", 60).as_deref(), Some("2026-12-02 14:37:20.040"));
        assert_eq!(local("2026-12-31T23:50:00Z", 330).as_deref(), Some("2027-01-01 05:20:00.000"));
        assert_eq!(local("2028-03-01T00:10:00.5Z", -60).as_deref(), Some("2028-02-29 23:10:00.500"));
        assert_eq!(local("2026-12-02Tnoon", 0), None);
    }

    #[test]
    fn a_line_has_its_time_once() {
        let mut log = LogBuffer::default();
        log.push_game_line(Stream::Stdout, "2026-12-01T19:19:55.123456Z ERROR bevy_ecs::system: gone: x");
        let entry = log.get(0).unwrap();
        assert_eq!(entry.text, "ERROR bevy_ecs::system: gone: x");
        assert!(entry.time.ends_with(":55.123"), "{}", entry.time);
        assert_eq!(log.last_problems(1), ["gone: x"]);
    }

    #[test]
    fn reads_tracing_levels() {
        let mut log = LogBuffer::default();
        log.push_game_line(Stream::Stdout, "2026-12-01T19:19:55Z  WARN bevy_ecs: careful");
        log.push_player_line(3, Stream::Stderr, "2026-12-01T19:19:56Z  INFO oxide_net: match: joining");
        let line = log.entries.back().unwrap();
        assert!(line.level == Level::Info && line.text.starts_with("[Player 3] ") && line.text.ends_with("match: joining"), "{}", line.text);
        log.entries.pop_back();
        log.push_game_line(Stream::Stderr, "thread 'main' panicked at src/main.rs:1:1");
        log.push_game_line(Stream::Stdout, "   ");
        assert_eq!(log.len(), 2);
        assert_eq!(log.get(0).unwrap().level, Level::Warn);
        assert_eq!(log.get(1).unwrap().level, Level::Warn);
    }

    #[test]
    fn drops_oldest_lines_past_capacity() {
        let mut log = LogBuffer::default();
        for i in 0..CAPACITY + 5 {
            log.editor(Level::Info, i.to_string());
        }
        assert_eq!(log.len(), CAPACITY);
        assert_eq!(log.get(0).unwrap().text, "5");
        assert_eq!(log.revision(), (CAPACITY + 5) as u64);
    }
}
