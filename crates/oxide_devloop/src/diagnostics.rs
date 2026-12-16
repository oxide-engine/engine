//! Cargo/rustc diagnostics in structured form, ready for a clickable
//! console: level, message, file, line and column.
//!
//! It starts from the `compiler-message` messages of `cargo build --message-format=json`.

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
    /// Internal compiler error.
    Ice,
    /// Side messages (`For more information about this error...`).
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

/// Position in the source. Lines and columns start at 1, as in rustc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    /// Absolute path when it could be resolved.
    pub file: PathBuf,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    /// Label of the span (`expected f32, found &str`).
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub level: Level,
    pub message: String,
    /// Error code, for example `E0308`.
    pub code: Option<String>,
    /// The primary span: where the click in the console leads.
    pub location: Option<SourceLocation>,
    /// Attached notes and suggestions.
    pub children: Vec<Diagnostic>,
    /// The text as rustc would print it.
    pub rendered: Option<String>,
    /// The crate it came from (cargo's `package_id`).
    pub package: Option<String>,
}

impl Diagnostic {
    /// `file:line:column: level: message`, the format that terminals and
    /// editors recognize as a link.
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

/// Converts the `message` field of a `compiler-message`. Relative paths
/// are resolved against `workspace_root`, the folder where cargo launches rustc.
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

/// The summary lines that rustc emits as errors but that point nowhere.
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
        let root = Path::new("C:/games/demo");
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
