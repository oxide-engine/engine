//! Posizioni sorgente e mappatura byte-offset <-> riga/colonna.

use serde::{Deserialize, Serialize};

/// Identificatore di un file sorgente `.ox` nel progetto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct FileId(pub u32);

/// Intervallo di byte `[start, end)` all'interno di un file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    pub const fn merge(self, other: Self) -> Self {
        let start = if self.start < other.start { self.start } else { other.start };
        let end = if self.end > other.end { self.end } else { other.end };
        Self { file: self.file, start, end }
    }

    pub const fn contains(self, offset: u32) -> bool {
        offset >= self.start && offset < self.end
    }

    pub const fn contains_inclusive(self, offset: u32) -> bool {
        offset >= self.start && offset <= self.end
    }

    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// Posizione riga/colonna (0-based per LSP/editor, convertibile in 1-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

/// Indice delle righe di un testo UTF-8 per conversioni rapide offset <-> riga/colonna.
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Vec<u32>,
    len: u32,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        Self { line_starts, len: text.len() as u32 }
    }

    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    pub fn line_col(&self, offset: u32) -> LineCol {
        let clamped = offset.min(self.len);
        let line = match self.line_starts.binary_search(&clamped) {
            Ok(exact) => exact,
            Err(next) => next.saturating_sub(1),
        };
        let col = clamped.saturating_sub(self.line_starts[line]);
        LineCol { line: line as u32, col }
    }

    pub fn offset(&self, line: u32, col: u32) -> u32 {
        let line_idx = (line as usize).min(self.line_starts.len().saturating_sub(1));
        let start = self.line_starts[line_idx];
        let next_start = self.line_starts.get(line_idx + 1).copied().unwrap_or(self.len);
        (start + col).min(next_start)
    }
}
