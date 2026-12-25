//! KiCad's files (netlists, symbol and footprint libraries, schematics,
//! library tables) are s-expressions: lists of bare words, quoted strings
//! and lists. This reads one and writes one. A quoted string and a bare
//! word are kept apart, as KiCad keeps them: `"1.27"` is a name, `1.27` a
//! number.

#[derive(Clone, Debug, PartialEq)]
pub enum Sexp {
    List(Vec<Sexp>),
    /// A bare word: `smd`, `1.27`, `yes`.
    Word(String),
    /// A quoted string, its escapes undone.
    Text(String),
}

impl Sexp {
    /// The first list in the text.
    pub fn parse(text: &str) -> Result<Sexp, String> {
        let b = text.as_bytes();
        let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'(' => {
                    stack.push(Vec::new());
                    i += 1;
                }
                b')' => {
                    let done = stack.pop().unwrap_or_default();
                    let Some(up) = stack.last_mut() else { return Err("a ) with no ( before it".into()) };
                    up.push(Sexp::List(done));
                    i += 1;
                }
                b'"' => {
                    let (s, next) = string_at(b, i).ok_or("a quoted string never closed")?;
                    stack.last_mut().expect("the root").push(Sexp::Text(s));
                    i = next;
                }
                c if c.is_ascii_whitespace() => i += 1,
                _ => {
                    let start = i;
                    while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'(' | b')' | b'"') {
                        i += 1;
                    }
                    stack.last_mut().expect("the root").push(Sexp::Word(String::from_utf8_lossy(&b[start..i]).into_owned()));
                }
            }
        }
        if stack.len() != 1 {
            return Err("a ( never closed".into());
        }
        stack.pop().unwrap_or_default().into_iter().find(|x| matches!(x, Sexp::List(_))).ok_or_else(|| "no list in the text".into())
    }

    /// What a list holds (nothing, for a word or a string).
    pub fn items(&self) -> &[Sexp] {
        match self {
            Sexp::List(v) => v,
            _ => &[],
        }
    }

    /// A word's or a string's text.
    pub fn atom(&self) -> Option<&str> {
        match self {
            Sexp::Word(s) | Sexp::Text(s) => Some(s),
            Sexp::List(_) => None,
        }
    }

    /// A list's first word: `pad` of `(pad "1" smd ...)`.
    pub fn head(&self) -> Option<&str> {
        self.items().first().and_then(Sexp::atom)
    }

    /// The nth item of a list when it is a word or a string: `arg(1)` of
    /// `(pad "1" smd ...)` is `1`.
    pub fn arg(&self, n: usize) -> Option<&str> {
        self.items().get(n).and_then(Sexp::atom)
    }

    /// The nth item as a number.
    pub fn number(&self, n: usize) -> Option<f64> {
        self.arg(n).and_then(|s| s.parse().ok())
    }

    /// The lists inside this one that start with `key`.
    pub fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Sexp> {
        self.items().iter().filter(move |x| matches!(x, Sexp::List(_)) && x.head() == Some(key))
    }

    /// The first list inside this one that starts with `key`.
    pub fn child(&self, key: &str) -> Option<&Sexp> {
        self.items().iter().find(|x| matches!(x, Sexp::List(_)) && x.head() == Some(key))
    }

    /// What follows `key` in the first list that starts with it: `value("ref")`
    /// of `(comp (ref "U1") ...)` is `U1`.
    pub fn value(&self, key: &str) -> Option<&str> {
        self.child(key).and_then(|c| c.arg(1))
    }

    /// The text of it, as KiCad lays its files out: a list of words on one
    /// line, each list inside another on a line of its own, a tab deeper.
    pub fn write(&self) -> String {
        let mut out = String::new();
        self.put(&mut out, 0);
        out.push('\n');
        out
    }

    fn put(&self, out: &mut String, depth: usize) {
        match self {
            Sexp::Word(s) => out.push_str(s),
            Sexp::Text(s) => {
                out.push('"');
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        c => out.push(c),
                    }
                }
                out.push('"');
            }
            Sexp::List(v) => {
                out.push('(');
                let mut broke = false;
                for (k, x) in v.iter().enumerate() {
                    if matches!(x, Sexp::List(_)) {
                        out.push('\n');
                        out.extend(std::iter::repeat_n('\t', depth + 1));
                        broke = true;
                    } else if k > 0 {
                        out.push(' ');
                    }
                    x.put(out, depth + 1);
                }
                if broke {
                    out.push('\n');
                    out.extend(std::iter::repeat_n('\t', depth));
                }
                out.push(')');
            }
        }
    }
}

/// A bare word, a quoted string, a list: for writing a file out.
pub fn w(s: impl ToString) -> Sexp {
    Sexp::Word(s.to_string())
}

pub fn q(s: impl ToString) -> Sexp {
    Sexp::Text(s.to_string())
}

pub fn l(items: Vec<Sexp>) -> Sexp {
    Sexp::List(items)
}

/// The quoted string that opens at `b[i]`, its escapes undone, and where
/// the text goes on after it.
pub fn string_at(b: &[u8], mut i: usize) -> Option<(String, usize)> {
    if b.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut s: Vec<u8> = Vec::new();
    loop {
        match *b.get(i)? {
            b'"' => return Some((String::from_utf8_lossy(&s).into_owned(), i + 1)),
            b'\\' => {
                s.push(match *b.get(i + 1)? {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    c => c,
                });
                i += 2;
            }
            c => {
                s.push(c);
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_written() {
        // rows: the text, and what is asked of it once read
        let text = r#"(export (version "E")
  (components
    (comp (ref "U1") (value "ATmega328P-AU") (footprint "Package_QFP:TQFP-32_7x7mm_P0.8mm")
      (fields (field (name "Group") "Micro \"controller\"\\n") (field (name "Size") "1.27"))))
  (nets (net (code 5) (name "~{RESET}/PC6") (node (ref "U1") (pin "29") (at 1.27 -2.54 90)))))"#;
        let s = Sexp::parse(text).expect("read");
        assert_eq!(s.head(), Some("export"));
        let comp = s.child("components").and_then(|c| c.child("comp")).expect("the part");
        assert_eq!(comp.value("ref"), Some("U1"));
        let fields: Vec<&Sexp> = comp.child("fields").expect("fields").all("field").collect();
        assert_eq!(fields.len(), 2);
        // a string's escapes are undone, and a string after a list is still found
        assert_eq!(fields[0].items().last().and_then(Sexp::atom), Some("Micro \"controller\"\\n"));
        // a quoted number is a string, a bare one a word
        assert_eq!(fields[1].items().last(), Some(&Sexp::Text("1.27".into())));
        let node = s.child("nets").and_then(|n| n.child("net")).and_then(|n| n.child("node")).expect("the node");
        assert_eq!(node.child("at").map(|a| a.items()[1].clone()), Some(Sexp::Word("1.27".into())));
        assert_eq!(node.child("at").and_then(|a| a.number(2)), Some(-2.54));
        assert_eq!(s.child("nets").and_then(|n| n.child("net")).and_then(|n| n.value("name")), Some("~{RESET}/PC6"));
        // written and read again it is the same thing, quoting and all
        let again = Sexp::parse(&s.write()).expect("read again");
        assert_eq!(again, s);
        assert!(s.write().contains(r#"(field (name "Size") "1.27")"#) || s.write().contains("\"1.27\""), "the quoted number stays quoted");
    }

    #[test]
    fn what_is_not_one_is_refused() {
        for (text, why) in [("(a (b)", "never closed"), ("(a))", "no ( before"), ("(a \"b)", "string never closed"), ("just words", "no list")] {
            let e = Sexp::parse(text).expect_err(text);
            assert!(e.contains(why), "{text}: {e}");
        }
    }
}
