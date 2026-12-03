//! Le righe dell'Output Log: quelle del gioco (stdout/stderr) e quelle
//! dell'editor stesso.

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
    /// Una riga che separa: un altro progetto, l'inizio e la fine del package.
    Divider,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub level: Level,
    pub source: Source,
    pub text: String,
}

/// Quante righe tiene la console prima di scartare le più vecchie.
const CAPACITY: usize = 10_000;

#[derive(Default)]
pub struct LogBuffer {
    entries: VecDeque<LogEntry>,
    /// Cresce a ogni riga aggiunta, anche quando le vecchie vengono scartate:
    /// la console lo usa per sapere se deve scorrere in fondo.
    revision: u64,
    /// Avvisi ed errori arrivati dall'avvio (non calano con `clear`): il
    /// pulsante dell'Output Log li confronta con quelli già visti.
    warnings: u64,
    errors: u64,
    /// Dentro un messaggio noto e innocuo (vedi [`KNOWN_NOISE`]): le sue righe
    /// di continuazione si saltano fino alla prossima riga con l'ora.
    muting: bool,
    /// Messaggi noti già nascosti, per la nota mostrata una volta sola.
    muted: u64,
}

/// Avvisi noti dei validation layer di Vulkan che non dipendono dal gioco:
/// wgpu-hal crea la swapchain della finestra con un formato modificabile (per
/// la vista sRGB) e il layer protesta per gli usi di immagine che quel formato
/// non supporta. Bevy chiede solo RENDER_ATTACHMENT: non c'è niente da
/// correggere qui, e il messaggio si ripete a ogni ridimensionamento.
const KNOWN_NOISE: &[&str] = &["VUID-VkSwapchainCreateInfoKHR-imageFormat-01778"];

/// Una riga del log di Bevy comincia con l'ora (`2026-12-02T13:37:20…`).
fn starts_with_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 11 && bytes[..4].iter().all(u8::is_ascii_digit) && bytes[4] == b'-' && bytes[10] == b'T'
}

/// `2026-12-02T13:37:20Z ERROR modulo::sotto: testo` → `testo`.
fn message(text: &str) -> &str {
    if !starts_with_timestamp(text) {
        return text;
    }
    text.split_once(": ").map_or(text, |(_, message)| message)
}

impl LogBuffer {
    pub fn push(&mut self, entry: LogEntry) {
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
    }

    /// Gli ultimi errori del gioco, senza ora e modulo.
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

    /// `(avvisi, errori)` dall'avvio.
    pub fn problem_counts(&self) -> (u64, u64) {
        (self.warnings, self.errors)
    }

    pub fn push_game_line(&mut self, stream: Stream, raw: &str) {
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
            // Su stderr finiscono anche i panic e i messaggi di Windows.
            Stream::Stderr => Level::Warn,
        });
        self.push(LogEntry {
            level,
            source: Source::Game,
            text,
        });
    }

    pub fn editor(&mut self, level: Level, text: impl Into<String>) {
        self.push(LogEntry {
            level,
            source: Source::Editor,
            text: text.into(),
        });
    }

    /// Una riga di separazione, del colore di `level`.
    pub fn divider(&mut self, level: Level, text: impl Into<String>) {
        self.push(LogEntry { level, source: Source::Divider, text: text.into() });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.revision += 1;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, index: usize) -> Option<&LogEntry> {
        self.entries.get(index)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// Toglie le sequenze di escape ANSI (colori) dal testo.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // I parametri finiscono con una lettera.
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

/// Il livello di una riga di `tracing` (`2026-12-01T10:00:00Z  WARN modulo: testo`).
fn parse_level(text: &str) -> Option<Level> {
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
        assert_eq!(strip_ansi("\u{1b}[2mora\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m x"), "ora  WARN x");
    }

    #[test]
    fn reads_tracing_levels() {
        let mut log = LogBuffer::default();
        log.push_game_line(Stream::Stdout, "2026-12-01T19:19:55Z  WARN bevy_ecs: attenzione");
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
