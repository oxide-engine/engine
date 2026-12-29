//! The text of a level, one object at a time.
//!
//! A level is RON: `(resources: {…}, entities: { 123: (components: { "type": value, … }), … })`.
//! Here it is cut in its objects without reading what is in them: the types of the components
//! are known only to the game, and an object that did not change goes back to the file letter
//! by letter.

use std::fmt;

/// An object as it is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block<'a> {
    pub number: u64,
    /// From the bracket after the number to the one that closes it.
    pub body: &'a str,
}

/// A level cut in its objects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Level<'a> {
    /// The value of `resources`.
    pub resources: &'a str,
    pub objects: Vec<Block<'a>>,
}

/// Where the text stopped making sense.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Error {}

/// Walks over RON without building anything.
struct Scanner<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    fn bytes(&self) -> &'a [u8] {
        self.text.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.at).copied()
    }

    fn error(&self, message: impl Into<String>) -> Error {
        let line = 1 + self.bytes()[..self.at.min(self.text.len())].iter().filter(|byte| **byte == b'\n').count();
        Error { line, message: message.into() }
    }

    /// Spaces and comments.
    fn space(&mut self) -> Result<(), Error> {
        loop {
            match self.peek() {
                Some(b' ' | b'\n' | b'\r' | b'\t') => self.at += 1,
                Some(b'/') => self.comment()?,
                _ => return Ok(()),
            }
        }
    }

    fn comment(&mut self) -> Result<(), Error> {
        match self.bytes().get(self.at + 1) {
            Some(b'/') => {
                self.at = self.text[self.at..].find('\n').map_or(self.text.len(), |end| self.at + end);
                Ok(())
            }
            Some(b'*') => {
                let start = self.at;
                let mut depth = 0;
                while self.at < self.text.len() {
                    match &self.bytes()[self.at..(self.at + 2).min(self.text.len())] {
                        b"/*" => {
                            depth += 1;
                            self.at += 2;
                        }
                        b"*/" => {
                            depth -= 1;
                            self.at += 2;
                            if depth == 0 {
                                return Ok(());
                            }
                        }
                        _ => self.at += 1,
                    }
                }
                self.at = start;
                Err(self.error("a comment that does not end"))
            }
            _ => Err(self.error("`/` where a value was expected")),
        }
    }

    /// The next thing that is written: a text, a word or a number, a sign. A comma before the
    /// end of a list is nothing. `None`: it is over, or makes no sense.
    fn token(&mut self) -> Option<&'a str> {
        self.space().ok()?;
        let start = self.at;
        match self.peek()? {
            b'"' => {
                self.quoted().ok()?;
            }
            b',' => {
                self.at += 1;
                self.space().ok()?;
                return if matches!(self.peek(), Some(b')' | b']' | b'}')) { self.token() } else { Some(",") };
            }
            b'(' | b')' | b'[' | b']' | b'{' | b'}' | b':' => self.at += 1,
            b'r' if self.raw().ok()? => {}
            b'\'' => self.character(),
            _ => {
                while self.peek().is_some_and(|byte| !b" \n\r\t\"(),:[]{}/".contains(&byte)) {
                    self.at += 1;
                }
            }
        }
        Some(&self.text[start..self.at])
    }

    fn eat(&mut self, byte: u8) -> Result<bool, Error> {
        self.space()?;
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        Ok(found)
    }

    fn expect(&mut self, byte: u8) -> Result<(), Error> {
        if self.eat(byte)? { Ok(()) } else { Err(self.error(format!("`{}` expected", byte as char))) }
    }

    /// `"text"`, with the escapes left as they are. The quotes stay out.
    fn quoted(&mut self) -> Result<&'a str, Error> {
        self.expect(b'"')?;
        let start = self.at;
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(&self.text[start..self.at - 1]);
                }
                Some(b'\\') => self.at += 2,
                Some(_) => self.at += 1,
                None => {
                    self.at = start;
                    return Err(self.error("a text that does not end"));
                }
            }
        }
    }

    /// `r"text"`, `r#"text"#`: `true` if there was one.
    fn raw(&mut self) -> Result<bool, Error> {
        let start = self.at;
        let marks = self.bytes()[self.at + 1..].iter().take_while(|byte| **byte == b'#').count();
        if self.bytes().get(self.at + 1 + marks) != Some(&b'"') {
            return Ok(false);
        }
        let end = format!("\"{}", "#".repeat(marks));
        let inside = self.at + 2 + marks;
        match self.text[inside..].find(&end) {
            Some(length) => {
                self.at = inside + length + end.len();
                Ok(true)
            }
            None => {
                self.at = start;
                Err(self.error("a text that does not end"))
            }
        }
    }

    /// `'x'`, `'\''`, `'\u{1f600}'`.
    fn character(&mut self) {
        self.at += if self.bytes().get(self.at + 1) == Some(&b'\\') { 3 } else { 2 };
        self.at = self.bytes()[self.at.min(self.text.len())..].iter().position(|b| *b == b'\'').map_or(self.text.len(), |to| self.at + to + 1);
    }

    /// A value, whatever it is: it stops at the comma or at the bracket after it.
    fn value(&mut self) -> Result<&'a str, Error> {
        self.space()?;
        let start = self.at;
        let mut end = start;
        let mut open = Vec::new();
        // Whether the byte before belongs to a word: `r` is then not the start of a text.
        let mut word = false;
        while let Some(byte) = self.peek() {
            let was_word = std::mem::replace(&mut word, byte.is_ascii_alphanumeric() || byte == b'_');
            match byte {
                b'"' => {
                    self.quoted()?;
                }
                b'r' if !was_word && self.raw()? => word = false,
                b'\'' => self.character(),
                b'/' => {
                    self.comment()?;
                    continue;
                }
                b'(' | b'[' | b'{' => {
                    open.push(byte);
                    self.at += 1;
                }
                b')' | b']' | b'}' => {
                    let Some(opened) = open.pop() else { break };
                    if !matches!((opened, byte), (b'(', b')') | (b'[', b']') | (b'{', b'}')) {
                        return Err(self.error(format!("`{}` closes `{}`", byte as char, opened as char)));
                    }
                    self.at += 1;
                }
                b',' if open.is_empty() => break,
                b' ' | b'\n' | b'\r' | b'\t' => {
                    self.at += 1;
                    continue;
                }
                _ => self.at += 1,
            }
            end = self.at;
        }
        if !open.is_empty() {
            return Err(self.error("a bracket that does not close"));
        }
        if end == start {
            return Err(self.error("a value expected"));
        }
        self.text.get(start..end).ok_or_else(|| self.error("a value that does not end"))
    }

    fn identifier(&mut self) -> Result<&'a str, Error> {
        self.space()?;
        let length = self.bytes()[self.at..].iter().take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_').count();
        if length == 0 {
            return Err(self.error("a name expected"));
        }
        self.at += length;
        Ok(&self.text[self.at - length..self.at])
    }

    /// `( field: value, … )`, with the name of the type in front or not.
    fn fields(&mut self, mut each: impl FnMut(&mut Self, &'a str) -> Result<(), Error>) -> Result<(), Error> {
        self.space()?;
        if self.peek().is_some_and(|byte| byte.is_ascii_alphabetic()) {
            self.identifier()?;
        }
        self.expect(b'(')?;
        while !self.eat(b')')? {
            let name = self.identifier()?;
            self.expect(b':')?;
            each(self, name)?;
            if !self.eat(b',')? {
                self.expect(b')')?;
                break;
            }
        }
        Ok(())
    }

    fn entries(&mut self, mut each: impl FnMut(&mut Self) -> Result<(), Error>) -> Result<(), Error> {
        self.expect(b'{')?;
        while !self.eat(b'}')? {
            each(self)?;
            if !self.eat(b',')? {
                self.expect(b'}')?;
                break;
            }
        }
        Ok(())
    }
}

/// Whether two objects are the same, however they are laid out: a file written by hand or by a
/// script is not written again for its spaces.
pub fn is_same(one: &str, other: &str) -> bool {
    if one == other {
        return true;
    }
    let (mut one, mut other) = (Scanner::new(one), Scanner::new(other));
    loop {
        match (one.token(), other.token()) {
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return [one, other].iter().all(|scanner| scanner.at == scanner.text.len()),
            _ => return false,
        }
    }
}

/// Cuts the text of a level (or of a tile, which is written the same way) in its objects.
pub fn split(text: &str) -> Result<Level<'_>, Error> {
    let mut scanner = Scanner::new(text);
    let mut level = Level { resources: "{}", objects: Vec::new() };
    scanner.fields(|scanner, field| {
        match field {
            "resources" => level.resources = scanner.value()?,
            "entities" => scanner.entries(|scanner| {
                let key = scanner.identifier()?;
                let number = key.parse().map_err(|_| scanner.error(format!("`{key}` is not the number of an object")))?;
                scanner.expect(b':')?;
                level.objects.push(Block { number, body: scanner.value()? });
                Ok(())
            })?,
            _ => {
                scanner.value()?;
            }
        }
        Ok(())
    })?;
    Ok(level)
}

/// The text of a level with these objects, in the order they come.
pub fn join<'a>(resources: &str, objects: impl IntoIterator<Item = (u64, &'a str)>) -> String {
    let mut out = format!("(\n  resources: {resources},\n  entities: {{\n");
    for (number, body) in objects {
        out.push_str("    ");
        out.push_str(&number.to_string());
        out.push_str(": ");
        out.push_str(body);
        out.push_str(",\n");
    }
    out.push_str("  },\n)");
    out
}

/// The components of an object: the path of the type and its value, as they are written.
pub fn components(body: &str) -> Result<Vec<(&str, &str)>, Error> {
    let mut scanner = Scanner::new(body);
    let mut out = Vec::new();
    scanner.fields(|scanner, field| {
        if field != "components" {
            scanner.value()?;
            return Ok(());
        }
        scanner.entries(|scanner| {
            let path = scanner.quoted()?;
            scanner.expect(b':')?;
            out.push((path, scanner.value()?));
            Ok(())
        })
    })?;
    Ok(out)
}

/// The value of a field of a component that is a struct: `(path: "props/chair.gltf")`.
pub fn field<'a>(value: &'a str, name: &str) -> Option<&'a str> {
    let mut found = None;
    let mut scanner = Scanner::new(value);
    scanner
        .fields(|scanner, field| {
            let value = scanner.value()?;
            if field == name {
                found = Some(value);
            }
            Ok(())
        })
        .ok()?;
    found
}

/// The text written as a RON string.
pub fn string(value: &str) -> Option<String> {
    ron::from_str(value).ok()
}

/// The numbers of the objects that `text` refers to and that `wanted` knows: every whole
/// number in it is tried, in the lists and in the structs, never inside a text.
pub fn numbers(text: &str, mut wanted: impl FnMut(u64) -> bool) -> Vec<u64> {
    let mut scanner = Scanner::new(text);
    let mut out = Vec::new();
    let mut word = false;
    while let Some(byte) = scanner.peek() {
        let was_word = std::mem::replace(&mut word, byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'+'));
        match byte {
            b'"' => {
                if scanner.quoted().is_err() {
                    break;
                }
            }
            b'r' if !was_word => match scanner.raw() {
                Ok(true) => word = false,
                Ok(false) => scanner.at += 1,
                Err(_) => break,
            },
            b'0'..=b'9' if !was_word => {
                let digits = scanner.bytes()[scanner.at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
                let end = scanner.at + digits;
                let whole = !matches!(scanner.bytes().get(end), Some(b'.' | b'e' | b'E' | b'x' | b'_'));
                if whole
                    && let Ok(number) = text[scanner.at..end].parse()
                    && wanted(number)
                    && !out.contains(&number)
                {
                    out.push(number);
                }
                scanner.at = end;
            }
            _ => scanner.at += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEVEL: &str = r##"(
  resources: {},
  entities: {
    // The first of them.
    4294966459: (
      components: {
        "bevy_ecs::name::Name": "A \"quoted\" (name, with] brackets",
        "game::Raw": r#"no "end" ) here"#,
        "game::Mark": ('(', '\'', '\u{29}'),
        "bevy_ecs::hierarchy::ChildOf": (77),
      },
    ),
    77: (
      components: {
        "bevy_camera::projection::Projection": Perspective((
          fov: 0.7853982, /* a comment ) /* in another */ */
        )),
        "oxide_runtime::instances::AssetInstance": (path: "props/chair.gltf"),
        "game::Links": (to: [4294966459, 12, 77.5], other: Some(4294966459)),
      },
    ),
  },
)"##;

    #[test]
    fn the_same_object_laid_out_in_another_way() {
        let tall = split(LEVEL).unwrap().objects.iter().map(|object| object.body).collect::<Vec<_>>();
        let short = [
            r##"(components: {"bevy_ecs::name::Name": "A \"quoted\" (name, with] brackets", "game::Raw": r#"no "end" ) here"#, "game::Mark": ('(', '\'', '\u{29}'), "bevy_ecs::hierarchy::ChildOf": (77)})"##,
            r#"(components:{"bevy_camera::projection::Projection":Perspective((fov:0.7853982)),"oxide_runtime::instances::AssetInstance":(path:"props/chair.gltf"),"game::Links":(to:[4294966459,12,77.5],other:Some(4294966459))})"#,
        ];
        for (tall, short) in tall.iter().zip(short) {
            assert!(is_same(tall, short) && is_same(short, tall), "{short}");
        }
        let changes = [("\"no \"end\"", "\"no  \"end\""), ("'('", "'['"), ("(77)", "(78)"), ("(77)", "()"), ("name, with", "name,with"), ("\"game::Raw\"", "\"game::Row\"")];
        for (from, to) in changes {
            assert!(short[0].contains(from) && !is_same(tall[0], &short[0].replace(from, to)), "{from}");
        }
        assert!(!is_same(tall[0], &short[0][..60]) && !is_same("(a: \"b", "(a: \"c"), "what does not end is not the same");
    }

    #[test]
    fn a_level_is_cut_in_its_objects_and_put_back() {
        let level = split(LEVEL).unwrap();
        assert_eq!(level.resources, "{}");
        assert_eq!(level.objects.iter().map(|o| o.number).collect::<Vec<_>>(), [4_294_966_459, 77]);
        let text = join(level.resources, level.objects.iter().map(|o| (o.number, o.body)));
        assert_eq!(split(&text).unwrap(), level, "nothing is lost on the way");
        assert_eq!(join("{}", split(&text).unwrap().objects.iter().map(|o| (o.number, o.body))), text);
    }

    #[test]
    fn the_components_of_an_object_are_found_without_knowing_them() {
        let level = split(LEVEL).unwrap();
        let first = components(level.objects[0].body).unwrap();
        assert_eq!(first.iter().map(|(path, _)| *path).collect::<Vec<_>>(), ["bevy_ecs::name::Name", "game::Raw", "game::Mark", "bevy_ecs::hierarchy::ChildOf"]);
        assert_eq!(string(first[0].1).unwrap(), "A \"quoted\" (name, with] brackets");
        assert_eq!(first[2].1, r"('(', '\'', '\u{29}')");
        let second = components(level.objects[1].body).unwrap();
        assert!(second[0].1.starts_with("Perspective(("));
        assert_eq!(field(second[1].1, "path").and_then(string).as_deref(), Some("props/chair.gltf"));
        assert_eq!(field(second[1].1, "other"), None);
    }

    #[test]
    fn references_are_whole_numbers_outside_of_texts() {
        let level = split(LEVEL).unwrap();
        let known = |number| number == 77 || number == 4_294_966_459;
        assert_eq!(numbers(level.objects[0].body, known), [77]);
        assert_eq!(numbers(level.objects[1].body, known), [4_294_966_459]);
        assert_eq!(numbers(r#"("77", r"77", a77, 0.77, 77)"#, known), [77]);
    }

    #[test]
    fn a_broken_level_says_where() {
        assert_eq!(split("(\n entities: {\n 1: (components: {)}").unwrap_err().line, 3);
        assert_eq!(split("(entities: { one: () })").unwrap_err().message, "`one` is not the number of an object");
        assert!(split("(entities: { 1: (components: {} )").is_err());
        assert!(split("(entities: { 1: \"abc").is_err());
        assert!(split("").is_err());
    }

    #[test]
    fn an_empty_level_and_a_named_one() {
        assert!(split("(resources: {}, entities: {})").unwrap().objects.is_empty());
        assert_eq!(split("World(entities: {5: (components: {}),},)").unwrap().objects[0].body, "(components: {})");
    }
}
