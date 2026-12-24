//! Reads the tables in `.lrtemplate` files. They are Lua, but only ever hold
//! plain data, so this reads data and nothing else.

use anyhow::{Result, bail};

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Text(String),
    /// Entries in order. Those without a name are list items.
    Table(Vec<(Option<String>, Data)>),
}

impl Data {
    pub fn get(&self, name: &str) -> Option<&Data> {
        let Self::Table(entries) = self else { return None };
        entries.iter().find(|(key, _)| key.as_deref() == Some(name)).map(|(_, value)| value)
    }

    pub fn text(&self) -> Option<&str> {
        if let Self::Text(text) = self { Some(text) } else { None }
    }
}

/// Deeper than any real file, and shallow enough not to run out of stack.
const DEEPEST: usize = 32;

/// Reads `name = { ... }`.
pub fn read(text: &str) -> Result<Data> {
    let mut reader = Reader { text: text.as_bytes(), at: 0 };
    reader.space();
    reader.word();
    reader.space();
    if !reader.take(b'=') {
        bail!("this is not a preset");
    }
    reader.value(0)
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn take(&mut self, wanted: u8) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    /// Skips spaces and comments.
    fn space(&mut self) {
        loop {
            while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                self.at += 1;
            }
            if !self.text[self.at.min(self.text.len())..].starts_with(b"--") {
                return;
            }
            while self.peek().is_some_and(|c| c != b'\n') {
                self.at += 1;
            }
        }
    }

    fn word(&mut self) -> String {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-' | b'+'))
        {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.text[start..self.at]).into_owned()
    }

    fn string(&mut self, quote: u8) -> Result<String> {
        let mut bytes = Vec::new();
        self.at += 1;
        loop {
            let Some(c) = self.peek() else { bail!("the file is cut short") };
            self.at += 1;
            match c {
                b'\\' => {
                    let Some(next) = self.peek() else { bail!("the file is cut short") };
                    self.at += 1;
                    match next {
                        b'n' => bytes.push(b'\n'),
                        b'r' => bytes.push(b'\r'),
                        b't' => bytes.push(b'\t'),
                        // Up to three digits stand for a byte.
                        b'0'..=b'9' => {
                            let mut byte = u32::from(next - b'0');
                            for _ in 0..2 {
                                let Some(digit @ b'0'..=b'9') = self.peek() else { break };
                                self.at += 1;
                                byte = byte * 10 + u32::from(digit - b'0');
                            }
                            bytes.push(byte.min(255) as u8);
                        }
                        _ => bytes.push(next),
                    }
                }
                _ if c == quote => return Ok(String::from_utf8_lossy(&bytes).into_owned()),
                _ => bytes.push(c),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Data> {
        self.space();
        match self.peek() {
            Some(quote @ (b'"' | b'\'')) => Ok(Data::Text(self.string(quote)?)),
            Some(b'{') if depth < DEEPEST => {
                self.at += 1;
                let mut entries = Vec::new();
                loop {
                    self.space();
                    if self.take(b'}') {
                        return Ok(Data::Table(entries));
                    }
                    entries.push(self.entry(depth)?);
                    self.space();
                    if !self.take(b',') && !self.take(b';') && self.peek() != Some(b'}') {
                        bail!("the preset is damaged");
                    }
                }
            }
            _ => {
                let word = self.word();
                if word.is_empty() {
                    bail!("the preset is damaged");
                }
                Ok(Data::Text(word))
            }
        }
    }

    fn entry(&mut self, depth: usize) -> Result<(Option<String>, Data)> {
        let start = self.at;
        let name = if self.take(b'[') {
            self.space();
            let name = match self.peek() {
                Some(quote @ (b'"' | b'\'')) => self.string(quote)?,
                _ => self.word(),
            };
            self.space();
            self.take(b']');
            name
        } else {
            self.word()
        };
        self.space();
        if !name.is_empty() && self.take(b'=') {
            return Ok((Some(name), self.value(depth + 1)?));
        }
        self.at = start;
        Ok((None, self.value(depth + 1)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_lists_and_text_are_read() {
        let data = read(
            r#"s = { title = "A \"b\" café", on = true, -- a comment
                value = { settings = { Exposure2012 = -0.35, Curve = { 0, 10, 255, 240, }, }, },
                ["odd name"] = 'x', }"#,
        )
        .unwrap();
        assert_eq!(data.get("title").and_then(Data::text), Some("A \"b\" café"));
        let settings = data.get("value").and_then(|v| v.get("settings")).unwrap();
        assert_eq!(settings.get("Exposure2012").and_then(Data::text), Some("-0.35"));
        let Some(Data::Table(curve)) = settings.get("Curve") else { panic!() };
        assert!(curve.len() == 4 && curve.iter().all(|(name, _)| name.is_none()));
        assert_eq!(data.get("odd name").and_then(Data::text), Some("x"));
    }

    #[test]
    fn damaged_files_are_errors_not_crashes() {
        let nested = format!("s = {}", "{".repeat(100_000));
        for text in ["", "s", "s =", "s = {", "s = { a = ", "s = { \"", "s = { a b }", &nested] {
            assert!(read(text).is_err(), "{}", &text[..text.len().min(20)]);
        }
    }
}
