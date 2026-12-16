//! Console variable files: the `[cvars]` section of the project file (`.oxideprj`) and
//! `Saved/cvars.toml`, local to the machine. Only the format lives here: whoever applies
//! the values is `oxide_cvar`, in the game. See `docs/console-variables.md`.
//!
//! Keys are written with the dots in quotes or as nested tables:
//!
//! ```toml
//! "r.patina.radiance_cache" = false
//!
//! [r.patina]
//! trace_distance_scale = 0.5
//! ```

use std::path::Path;

use anyhow::Context;

/// The type a value is written with in the file, so that it stays readable
/// (`false`, `0.5`, `"Float16"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CvarFileKind {
    Bool,
    Int,
    Float,
    Text,
}

/// The `name=value` pairs of a table, with nested tables joined by dots and
/// the values as text. Names are lowercase, in alphabetical order.
pub fn flatten(table: &toml::Table) -> Vec<(String, String)> {
    let mut out = Vec::new();
    collect(table, "", &mut out);
    out.sort();
    out
}

fn collect(table: &toml::Table, prefix: &str, out: &mut Vec<(String, String)>) {
    for (key, value) in table {
        let name = if prefix.is_empty() { key.to_ascii_lowercase() } else { format!("{prefix}.{}", key.to_ascii_lowercase()) };
        match value {
            toml::Value::Table(inner) => collect(inner, &name, out),
            toml::Value::String(text) => out.push((name, text.clone())),
            toml::Value::Boolean(flag) => out.push((name, if *flag { "1" } else { "0" }.to_owned())),
            other => out.push((name, other.to_string())),
        }
    }
}

/// Reads `Saved/cvars.toml`. A missing file is empty.
pub fn read_file(path: &Path) -> anyhow::Result<Vec<(String, String)>> {
    Ok(flatten(&read_table(path)?))
}

fn read_table(path: &Path) -> anyhow::Result<toml::Table> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(err) => return Err(err).with_context(|| format!("cannot read {}", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("{} is not valid TOML", path.display()))
}

/// The `name → TOML value` pairs, with nested tables joined by dots.
fn flatten_values(table: &toml::Table, prefix: &str, out: &mut Vec<(String, toml::Value)>) {
    for (key, value) in table {
        let name = if prefix.is_empty() { key.to_ascii_lowercase() } else { format!("{prefix}.{}", key.to_ascii_lowercase()) };
        match value {
            toml::Value::Table(inner) => flatten_values(inner, &name, out),
            other => out.push((name, other.clone())),
        }
    }
}

/// Writes (or, with `None`, removes) a value in `Saved/cvars.toml`, creating
/// the file and folder if needed. The file is rewritten with one key per line,
/// in alphabetical order; the values that were there stay, with their type.
pub fn write_value(path: &Path, name: &str, value: Option<(&str, CvarFileKind)>) -> anyhow::Result<()> {
    let mut values = Vec::new();
    flatten_values(&read_table(path)?, "", &mut values);
    let name = name.trim().to_ascii_lowercase();
    values.retain(|(existing, _)| *existing != name);
    if let Some((text, kind)) = value {
        values.push((name, encode(text, kind)?));
    }
    values.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = String::from("# Console variables of this machine. Not for version control.\n");
    for (key, value) in values {
        out.push_str(&format!("{} = {value}\n", toml::Value::String(key)));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    }
    std::fs::write(path, out).with_context(|| format!("cannot write {}", path.display()))
}

/// The value as TOML of the right type.
fn encode(text: &str, kind: CvarFileKind) -> anyhow::Result<toml::Value> {
    let value = match kind {
        CvarFileKind::Bool => toml::Value::Boolean(matches!(text.trim(), "1" | "true" | "on" | "yes")),
        CvarFileKind::Int => toml::Value::Integer(text.trim().parse().with_context(|| format!("'{text}' is not an integer"))?),
        CvarFileKind::Float => toml::Value::Float(text.trim().parse().with_context(|| format!("'{text}' is not a number"))?),
        CvarFileKind::Text => toml::Value::String(text.to_owned()),
    };
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_tables_become_dotted_names() {
        let table: toml::Table = toml::from_str(
            r#"
            "r.Patina.radiance_cache" = false
            [r.patina]
            trace_distance_scale = 0.5
            lighting_data_format = "Float16"
            [p]
            substeps = 4
            "#,
        )
        .unwrap();
        assert_eq!(
            flatten(&table),
            [
                ("p.substeps".to_owned(), "4".to_owned()),
                ("r.patina.lighting_data_format".to_owned(), "Float16".to_owned()),
                ("r.patina.radiance_cache".to_owned(), "0".to_owned()),
                ("r.patina.trace_distance_scale".to_owned(), "0.5".to_owned()),
            ]
        );
    }

    #[test]
    fn values_are_written_and_removed() {
        let dir = std::env::temp_dir().join(format!("oxide_cvars_file_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let path = dir.join("Saved").join("cvars.toml");
        assert!(read_file(&path).unwrap().is_empty());

        write_value(&path, "r.patina.radiance_cache", Some(("0", CvarFileKind::Bool))).unwrap();
        write_value(&path, "r.patina.trace_distance_scale", Some(("0.5", CvarFileKind::Float))).unwrap();
        write_value(&path, "r.patina.lighting_data_format", Some(("Float16", CvarFileKind::Text))).unwrap();
        write_value(&path, "R.Patina.Trace_Distance_Scale", Some(("2", CvarFileKind::Float))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"r.patina.radiance_cache\" = false\n"), "{text}");
        assert!(text.contains("\"r.patina.trace_distance_scale\" = 2.0\n"), "{text}");
        assert!(text.contains("\"r.patina.lighting_data_format\" = \"Float16\"\n"), "{text}");
        assert_eq!(read_file(&path).unwrap().len(), 3);

        write_value(&path, "r.patina.lighting_data_format", None).unwrap();
        assert_eq!(
            read_file(&path).unwrap(),
            [
                ("r.patina.radiance_cache".to_owned(), "0".to_owned()),
                ("r.patina.trace_distance_scale".to_owned(), "2.0".to_owned()),
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_files_are_errors_not_panics() {
        let dir = std::env::temp_dir().join(format!("oxide_cvars_broken_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cvars.toml");
        std::fs::write(&path, "this is not = = toml").unwrap();
        assert!(read_file(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
