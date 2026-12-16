//! The translators' sheet: UTF-8 CSV that Excel and online spreadsheets open
//! without losing accents. The key is the first column, then one per language;
//! the header reads `it (Italiano)`.

/// The languages (code, name) and one row per key with a text per language.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sheet {
    pub languages: Vec<(String, String)>,
    pub rows: Vec<(String, Vec<String>)>,
}

const BOM: char = '\u{feff}';

fn quote(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r', ';']) || cell.starts_with(' ') || cell.ends_with(' ') {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_owned()
    }
}

pub fn write(sheet: &Sheet) -> String {
    let mut out = String::from(BOM);
    let header: Vec<String> = std::iter::once("key".to_owned())
        .chain(sheet.languages.iter().map(|(code, name)| if name.is_empty() || name == code { code.clone() } else { format!("{code} ({name})") }))
        .collect();
    out.push_str(&header.iter().map(|cell| quote(cell)).collect::<Vec<_>>().join(","));
    out.push_str("\r\n");
    for (key, texts) in &sheet.rows {
        let cells: Vec<String> = std::iter::once(quote(key)).chain(texts.iter().map(|text| quote(text))).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// The cells, with the separator the file uses (`,` or `;`, as Excel saves
/// with an Italian locale).
fn cells(text: &str) -> Result<Vec<Vec<String>>, String> {
    let text = text.trim_start_matches(BOM);
    let first = text.lines().next().unwrap_or_default();
    let separator = if first.matches(';').count() > first.matches(',').count() { ';' } else { ',' };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if c == separator && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if quoted {
        return Err("a quoted cell is never closed".into());
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    Ok(rows)
}

pub fn read(text: &str) -> Result<Sheet, String> {
    let mut rows = cells(text)?.into_iter();
    let header = rows.next().ok_or("the file is empty")?;
    if header.first().map(|cell| cell.trim().to_ascii_lowercase()) != Some("key".into()) {
        return Err("the first column must be 'key'".into());
    }
    let languages: Vec<(String, String)> = header[1..]
        .iter()
        .map(|cell| {
            let cell = cell.trim();
            match cell.split_once(" (") {
                Some((code, name)) => (code.trim().to_owned(), name.trim_end_matches(')').trim().to_owned()),
                None => (cell.to_owned(), cell.to_owned()),
            }
        })
        .collect();
    if languages.is_empty() {
        return Err("there are no language columns after 'key'".into());
    }
    let rows = rows
        .map(|row| {
            let key = row.first().map(|key| key.trim().to_owned()).unwrap_or_default();
            let texts = (0..languages.len()).map(|i| row.get(i + 1).cloned().unwrap_or_default()).collect();
            (key, texts)
        })
        .filter(|(key, _)| !key.is_empty())
        .collect();
    Ok(Sheet { languages, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sheet_survives_the_round_trip() {
        let sheet = Sheet {
            languages: vec![("en".into(), "English".into()), ("it".into(), "Italiano".into())],
            rows: vec![
                ("menu.play".into(), vec!["Play".into(), "Gioca".into()]),
                ("hud.quote".into(), vec!["Say \"hi\", then go\nnow".into(), String::new()]),
            ],
        };
        let text = write(&sheet);
        assert!(text.starts_with("\u{feff}key,en (English),it (Italiano)\r\n"));
        assert_eq!(read(&text).unwrap(), sheet);
    }

    #[test]
    fn excel_with_semicolons_is_read() {
        let sheet = read("key;en;fr\r\nmenu.play;Play;Jouer\r\n\r\n").unwrap();
        assert_eq!(sheet.languages[1], ("fr".into(), "fr".into()));
        assert_eq!(sheet.rows, vec![("menu.play".to_owned(), vec!["Play".to_owned(), "Jouer".to_owned()])]);
        assert!(read("name,en\nx,y").is_err() && read("key,\"en").is_err());
    }
}
