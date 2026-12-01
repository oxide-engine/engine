//! Diagnostica di cargo/rustc in forma strutturata, pronta per una console
//! cliccabile: livello, messaggio, file, riga e colonna.
//!
//! Si parte dai messaggi `compiler-message` di `cargo build --message-format=json`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Error,
    Warning,
    Note,
    Help,
    /// Errore interno del compilatore.
    Ice,
    /// Messaggi di contorno (`For more information about this error...`).
    FailureNote,
}

impl Level {
    fn parse(level: &str) -> Self {
        match level {
            "error" => Self::Error,
            "warning" => Self::Warning,
            "note" => Self::Note,
            "help" => Self::Help,
            "failure-note" => Self::FailureNote,
            l if l.contains("internal compiler error") => Self::Ice,
            _ => Self::Note,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
            Self::Help => "help",
            Self::Ice => "ice",
            Self::FailureNote => "failure-note",
        }
    }
}

/// Posizione nel sorgente. Righe e colonne partono da 1, come in rustc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    /// Percorso assoluto quando è stato possibile risolverlo.
    pub file: PathBuf,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    /// Etichetta dello span (`expected f32, found &str`).
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub level: Level,
    pub message: String,
    /// Codice dell'errore, per esempio `E0308`.
    pub code: Option<String>,
    /// Lo span primario: dove porta il clic nella console.
    pub location: Option<SourceLocation>,
    /// Note e suggerimenti allegati.
    pub children: Vec<Diagnostic>,
    /// Il testo come lo stamperebbe rustc.
    pub rendered: Option<String>,
    /// Il crate in cui è nato (`package_id` di cargo).
    pub package: Option<String>,
}

impl Diagnostic {
    /// `file:riga:colonna: livello: messaggio`, il formato che terminali ed
    /// editor riconoscono come link.
    pub fn one_line(&self) -> String {
        let code = self.code.as_deref().map(|c| format!("[{c}]")).unwrap_or_default();
        match &self.location {
            Some(loc) => format!(
                "{}:{}:{}: {}{code}: {}",
                loc.file.display(),
                loc.line,
                loc.column,
                self.level.as_str(),
                self.message
            ),
            None => format!("{}{code}: {}", self.level.as_str(), self.message),
        }
    }
}

/// Converte il campo `message` di un `compiler-message`. I percorsi relativi
/// vengono risolti rispetto a `workspace_root`, la cartella in cui cargo lancia rustc.
pub fn parse_compiler_message(message: &Value, package: Option<&str>, workspace_root: &Path) -> Option<Diagnostic> {
    let level = Level::parse(message.get("level")?.as_str()?);
    let text = message.get("message")?.as_str()?.to_owned();
    let code = message
        .get("code")
        .and_then(|c| c.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let spans = message.get("spans").and_then(Value::as_array);
    let location = spans.and_then(|spans| {
        spans
            .iter()
            .find(|s| s.get("is_primary").and_then(Value::as_bool) == Some(true))
            .or_else(|| spans.first())
            .and_then(|span| parse_span(span, workspace_root))
    });
    let children = message
        .get("children")
        .and_then(Value::as_array)
        .map(|children| {
            children
                .iter()
                .filter_map(|child| parse_compiler_message(child, package, workspace_root))
                .collect()
        })
        .unwrap_or_default();
    Some(Diagnostic {
        level,
        message: text,
        code,
        location,
        children,
        rendered: message.get("rendered").and_then(Value::as_str).map(str::to_owned),
        package: package.map(str::to_owned),
    })
}

fn parse_span(span: &Value, workspace_root: &Path) -> Option<SourceLocation> {
    let number = |key: &str| span.get(key).and_then(Value::as_u64).map(|n| n as u32);
    let file = PathBuf::from(span.get("file_name")?.as_str()?);
    let file = if file.is_relative() { workspace_root.join(file) } else { file };
    Some(SourceLocation {
        file,
        line: number("line_start")?,
        column: number("column_start")?,
        end_line: number("line_end")?,
        end_column: number("column_end")?,
        label: span.get("label").and_then(Value::as_str).map(str::to_owned),
    })
}

/// Le righe di riepilogo che rustc emette come errori ma non puntano a nulla.
pub fn is_noise(diagnostic: &Diagnostic) -> bool {
    diagnostic.level == Level::FailureNote
        || (diagnostic.location.is_none()
            && (diagnostic.message.starts_with("aborting due to")
                || diagnostic.message.contains("warning emitted")
                || diagnostic.message.contains("warnings emitted")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_type_mismatch() {
        let message = json!({
            "$message_type": "diagnostic",
            "message": "mismatched types",
            "code": { "code": "E0308", "explanation": "..." },
            "level": "error",
            "spans": [
                { "file_name": "src/main.rs", "line_start": 3, "line_end": 3, "column_start": 18,
                  "column_end": 25, "is_primary": false, "label": "expected due to this" },
                { "file_name": "src/main.rs", "line_start": 3, "line_end": 3, "column_start": 24,
                  "column_end": 31, "is_primary": true, "label": "expected `f32`, found `&str`" }
            ],
            "children": [
                { "message": "consider removing the quotes", "code": null, "level": "help",
                  "spans": [], "children": [], "rendered": null }
            ],
            "rendered": "error[E0308]: mismatched types\n..."
        });
        let root = Path::new("C:/giochi/demo");
        let diagnostic = parse_compiler_message(&message, Some("demo 0.1.0"), root).unwrap();
        assert_eq!(diagnostic.level, Level::Error);
        assert_eq!(diagnostic.code.as_deref(), Some("E0308"));
        let loc = diagnostic.location.as_ref().unwrap();
        assert_eq!(loc.file, root.join("src/main.rs"));
        assert_eq!((loc.line, loc.column), (3, 24));
        assert_eq!(diagnostic.children[0].level, Level::Help);
        assert!(diagnostic.one_line().ends_with("src/main.rs:3:24: error[E0308]: mismatched types"));
        assert!(!is_noise(&diagnostic));
    }

    #[test]
    fn summary_lines_are_noise() {
        let message = json!({ "message": "aborting due to 1 previous error", "level": "error",
                              "spans": [], "children": [], "code": null });
        let diagnostic = parse_compiler_message(&message, None, Path::new(".")).unwrap();
        assert!(is_noise(&diagnostic));
    }
}
