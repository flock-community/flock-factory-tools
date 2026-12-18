//! YAML to `serde_json::Value`, keeping key order and the line of every node.
//!
//! Built on `saphyr-parser` events rather than a YAML DOM, because the events carry a span
//! for every node and let us reject what a factory never needs instead of half-supporting it.

use std::collections::{BTreeMap, HashSet};

use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span};
use serde_json::{Map, Number, Value};

/// A parsed YAML document and the 1-based line of each node, keyed by JSON pointer.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Document {
    pub value: Value,
    lines: BTreeMap<String, usize>,
}

impl Document {
    /// Line of exactly the node at `pointer`.
    pub fn line_of(&self, pointer: &str) -> Option<usize> {
        self.lines.get(pointer).copied()
    }

    /// Line of the node at `pointer`, or of its nearest ancestor that has one.
    ///
    /// Object members map to the line of their key, so an error about a nested mapping points
    /// at the key that opens it.
    pub fn line(&self, pointer: &str) -> Option<usize> {
        let mut at = pointer;
        loop {
            if let Some(line) = self.lines.get(at) {
                return Some(*line);
            }
            at = &at[..at.rfind('/')?];
        }
    }
}

/// Why a document was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum YamlError {
    /// Not valid YAML, or YAML that OFS forbids (duplicate keys).
    Invalid { line: usize, message: String },
    /// Valid YAML using a feature the loader deliberately does not support.
    Unsupported { line: usize, message: String },
}

/// `CRLF` and lone `CR` to `LF`, as OFS asks parsers to do; the line count stays the same.
pub(crate) fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Parse one YAML document. `first_line` is the file line the text starts on, so that
/// frontmatter lines are reported as lines of the whole file.
pub(crate) fn parse(text: &str, first_line: usize) -> Result<Document, YamlError> {
    let mut builder = Builder {
        events: Parser::new_from_str(text),
        offset: first_line - 1,
        lines: BTreeMap::new(),
    };
    let value = builder.stream()?;
    Ok(Document {
        value,
        lines: builder.lines,
    })
}

/// A Markdown file's frontmatter text, the file line it starts on, and the body after it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Frontmatter<'a> {
    pub yaml: &'a str,
    pub first_line: usize,
    pub body: &'a str,
}

/// Split `---` fenced frontmatter from the body (OFS §3). Expects normalised newlines.
pub(crate) fn split_frontmatter(text: &str) -> Result<Frontmatter<'_>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| (text == "---").then_some(""))
    else {
        return Err("the file must begin with a `---` frontmatter fence".into());
    };
    let mut start = 0;
    loop {
        let end = rest[start..].find('\n').map_or(rest.len(), |i| start + i);
        if rest[start..end].trim_end() == "---" {
            let body = if end < rest.len() {
                &rest[end + 1..]
            } else {
                ""
            };
            return Ok(Frontmatter {
                yaml: &rest[..start],
                first_line: 2,
                body,
            });
        }
        if end >= rest.len() {
            return Err("the frontmatter has no closing `---` fence".into());
        }
        start = end + 1;
    }
}

struct Builder<'a> {
    events: Parser<'a, saphyr_parser::StrInput<'a>>,
    offset: usize,
    lines: BTreeMap<String, usize>,
}

impl<'a> Builder<'a> {
    fn line(&self, span: &Span) -> usize {
        span.start.line() + self.offset
    }

    fn scan_error(&self, e: &ScanError) -> YamlError {
        YamlError::Invalid {
            line: e.marker().line() + self.offset,
            message: e.info().to_string(),
        }
    }

    fn next(&mut self) -> Result<(Event<'a>, Span), YamlError> {
        match self.events.next() {
            Some(Ok(event)) => Ok(event),
            Some(Err(e)) => Err(self.scan_error(&e)),
            None => Err(YamlError::Invalid {
                line: self.offset + 1,
                message: "unexpected end of the event stream".into(),
            }),
        }
    }

    fn unsupported(&self, span: &Span, message: &str) -> YamlError {
        YamlError::Unsupported {
            line: self.line(span),
            message: message.into(),
        }
    }

    fn stream(&mut self) -> Result<Value, YamlError> {
        let (first, _) = self.next()?;
        debug_assert!(matches!(first, Event::StreamStart));
        let (event, span) = self.next()?;
        let value = match event {
            Event::StreamEnd => {
                self.lines.insert(String::new(), self.offset + 1);
                return Ok(Value::Null);
            }
            Event::DocumentStart(_) => {
                let (event, span) = self.next()?;
                self.node(event, span, String::new())?
            }
            _ => return Err(self.unsupported(&span, "expected a YAML document")),
        };
        let (end, _) = self.next()?;
        debug_assert!(matches!(end, Event::DocumentEnd));
        match self.next()? {
            (Event::StreamEnd, _) => Ok(value),
            (_, span) => Err(self.unsupported(
                &span,
                "a second YAML document; a factory file holds exactly one",
            )),
        }
    }

    fn node(&mut self, event: Event<'a>, span: Span, pointer: String) -> Result<Value, YamlError> {
        let line = self.line(&span);
        let value = match event {
            Event::Alias(_) => return Err(self.unsupported(&span, "aliases are not supported")),
            Event::Scalar(text, style, anchor, tag) => {
                self.plain_node(&span, anchor, tag.is_some())?;
                scalar(&text, style).ok_or_else(|| {
                    self.unsupported(&span, &format!("`{text}` has no JSON value"))
                })?
            }
            Event::SequenceStart(anchor, tag) => {
                self.plain_node(&span, anchor, tag.is_some())?;
                let mut items = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if matches!(event, Event::SequenceEnd) {
                        break;
                    }
                    let child = format!("{pointer}/{}", items.len());
                    items.push(self.node(event, span, child)?);
                }
                Value::Array(items)
            }
            Event::MappingStart(anchor, tag) => {
                self.plain_node(&span, anchor, tag.is_some())?;
                self.mapping(&pointer)?
            }
            _ => return Err(self.unsupported(&span, "unexpected YAML event")),
        };
        self.lines.entry(pointer).or_insert(line);
        Ok(value)
    }

    fn mapping(&mut self, pointer: &str) -> Result<Value, YamlError> {
        let mut map = Map::new();
        let mut seen = HashSet::new();
        loop {
            let (event, span) = self.next()?;
            let key = match event {
                Event::MappingEnd => break,
                Event::Scalar(text, style, anchor, tag) => {
                    self.plain_node(&span, anchor, tag.is_some())?;
                    match scalar(&text, style) {
                        Some(Value::String(key)) => key,
                        _ => {
                            return Err(self.unsupported(
                                &span,
                                &format!("key `{text}` is not a string; quote it"),
                            ));
                        }
                    }
                }
                Event::Alias(_) => {
                    return Err(self.unsupported(&span, "aliases are not supported"));
                }
                _ => return Err(self.unsupported(&span, "mapping keys must be strings")),
            };
            if !seen.insert(key.clone()) {
                return Err(YamlError::Invalid {
                    line: self.line(&span),
                    message: format!("duplicate key `{key}`"),
                });
            }
            let child = format!("{pointer}/{}", escape(&key));
            // The key's line wins over the value's: a nested mapping starts on the next line.
            self.lines.insert(child.clone(), self.line(&span));
            let (event, value_span) = self.next()?;
            let value = self.node(event, value_span, child)?;
            map.insert(key, value);
        }
        Ok(Value::Object(map))
    }

    fn plain_node(&self, span: &Span, anchor: usize, tagged: bool) -> Result<(), YamlError> {
        if anchor != 0 {
            return Err(self.unsupported(span, "anchors are not supported"));
        }
        if tagged {
            return Err(self.unsupported(span, "tags are not supported"));
        }
        Ok(())
    }
}

/// JSON pointer escaping of one reference token.
pub(crate) fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

/// Resolve a scalar with the YAML 1.2 core schema. `None` for values JSON cannot hold.
fn scalar(text: &str, style: ScalarStyle) -> Option<Value> {
    if style != ScalarStyle::Plain {
        return Some(Value::String(text.to_string()));
    }
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Some(Value::Null),
        "true" | "True" | "TRUE" => return Some(Value::Bool(true)),
        "false" | "False" | "FALSE" => return Some(Value::Bool(false)),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF"
        | ".nan" | ".NaN" | ".NAN" => return None,
        _ => {}
    }
    if let Some(int) = integer(text) {
        return int;
    }
    if is_float(text) {
        return text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number);
    }
    Some(Value::String(text.to_string()))
}

/// `Some(None)`: an integer JSON cannot hold; `None`: not an integer at all.
fn integer(text: &str) -> Option<Option<Value>> {
    let (radix, digits) = if let Some(octal) = text.strip_prefix("0o") {
        (8, octal)
    } else if let Some(hex) = text.strip_prefix("0x") {
        (16, hex)
    } else {
        let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
        if unsigned.is_empty() || !unsigned.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some(
            text.parse::<i64>()
                .map(Value::from)
                .or_else(|_| text.parse::<u64>().map(Value::from))
                .ok(),
        );
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(u64::from_str_radix(digits, radix).ok().map(Value::from))
}

/// The core schema's float pattern: `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`.
fn is_float(text: &str) -> bool {
    let s = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some(("", frac)) => digits(frac),
        Some((int, frac)) => digits(int) && (frac.is_empty() || digits(frac)),
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    mantissa_ok && exponent_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(text: &str) -> Document {
        parse(text, 1).unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn unsupported(text: &str) -> usize {
        match parse(text, 1) {
            Err(YamlError::Unsupported { line, .. }) => line,
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    #[test]
    fn values_keep_key_order_and_core_schema_types() {
        let d = doc(concat!(
            "z: \"0.2.0\"\n",
            "a: 1800\n",
            "m: 0.3\n",
            "b: true\n",
            "n: ~\n",
            "e:\n",
            "s: no\n",
            "o: 0o17\n",
            "h: 0x1F\n",
            "x: 1e3\n",
            "q: '42'\n",
            "l: [a, 'b']\n",
            "t: ./gradlew check\n",
            "neg: -2\n",
        ));
        assert_eq!(
            d.value,
            json!({ "z": "0.2.0", "a": 1800, "m": 0.3, "b": true, "n": null, "e": null,
                    "s": "no", "o": 15, "h": 31, "x": 1000.0, "q": "42", "l": ["a", "b"],
                    "t": "./gradlew check", "neg": -2 })
        );
        let keys: Vec<&String> = d.value.as_object().unwrap().keys().collect();
        assert_eq!(keys[0], "z", "key order is kept, not sorted");
    }

    #[test]
    fn block_scalars_are_strings() {
        let d = doc("p: |\n  line one\n  line two\nf: >\n  folded\n  text\n");
        assert_eq!(
            d.value,
            json!({ "p": "line one\nline two\n", "f": "folded text\n" })
        );
    }

    #[test]
    fn every_node_has_a_line_and_members_use_their_key_line() {
        let d = doc(concat!(
            "# comment\n",
            "name: f\n",
            "blueprint:\n",
            "  stages:\n",
            "    build:\n",
            "      worker: builder\n",
            "      to:\n",
            "        - { stage: a, when: x }\n",
            "        - stage: b\n",
            "          when: y\n",
        ));
        assert_eq!(d.line("/name"), Some(2));
        assert_eq!(d.line("/blueprint"), Some(3));
        assert_eq!(d.line("/blueprint/stages/build"), Some(5));
        assert_eq!(d.line("/blueprint/stages/build/worker"), Some(6));
        assert_eq!(d.line("/blueprint/stages/build/to/0/when"), Some(8));
        assert_eq!(d.line("/blueprint/stages/build/to/1"), Some(9));
        assert_eq!(d.line("/blueprint/stages/build/to/1/when"), Some(10));
        assert_eq!(
            d.line("/blueprint/stages/build/nothing/here"),
            Some(5),
            "falls back to the nearest ancestor"
        );
    }

    #[test]
    fn first_line_offsets_every_line() {
        let d = parse("a: 1\nb:\n  c: 2\n", 2).unwrap();
        assert_eq!(d.line("/a"), Some(2));
        assert_eq!(d.line("/b/c"), Some(4));
    }

    #[test]
    fn pointer_tokens_are_escaped() {
        let d = doc("\"a/b\": 1\n\"c~d\": 2\n");
        assert_eq!(d.line("/a~1b"), Some(1));
        assert_eq!(d.line("/c~0d"), Some(2));
    }

    #[test]
    fn empty_document_is_null() {
        assert_eq!(doc("").value, Value::Null);
        assert_eq!(doc("# only a comment\n").value, Value::Null);
    }

    #[test]
    fn duplicate_keys_are_invalid() {
        assert_eq!(
            parse("a: 1\nb:\n  c: 1\n  c: 2\n", 1),
            Err(YamlError::Invalid {
                line: 4,
                message: "duplicate key `c`".into()
            })
        );
    }

    #[test]
    fn syntax_errors_carry_a_line() {
        match parse("a: 1\nb: [x\nc: 2\n", 1) {
            Err(YamlError::Invalid { line, .. }) => assert!((2..=4).contains(&line), "{line}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn features_a_factory_does_not_need_are_rejected() {
        assert_eq!(unsupported("a: &x 1\nb: 2\n"), 1);
        // An alias always follows its anchor, so the anchor is what gets reported.
        assert_eq!(unsupported("a: &x 1\nb: *x\n"), 1);
        assert_eq!(unsupported("a: !!str 1\n"), 1);
        assert_eq!(unsupported("a: 1\n---\nb: 2\n"), 2);
        assert_eq!(unsupported("a: 1\n1: b\n"), 2);
        assert_eq!(unsupported("true: b\n"), 1);
        assert_eq!(unsupported("? [a]\n: b\n"), 1);
        assert_eq!(unsupported("a: .inf\n"), 1);
    }

    #[test]
    fn crlf_and_cr_become_lf() {
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
    }

    #[test]
    fn frontmatter_splits_at_the_fences() {
        let f = split_frontmatter("---\na: 1\n---\nBody\n").unwrap();
        assert_eq!(
            f,
            Frontmatter {
                yaml: "a: 1\n",
                first_line: 2,
                body: "Body\n"
            }
        );
        let empty = split_frontmatter("---\n---\n").unwrap();
        assert_eq!((empty.yaml, empty.body), ("", ""));
        let at_eof = split_frontmatter("---\na: 1\n---").unwrap();
        assert_eq!((at_eof.yaml, at_eof.body), ("a: 1\n", ""));
        assert!(split_frontmatter("\u{feff}---\na: 1\n---\n").is_ok());
    }

    #[test]
    fn frontmatter_needs_both_fences() {
        assert!(split_frontmatter("a: 1\n---\nBody\n").is_err());
        assert!(split_frontmatter("---\na: 1\nBody\n").is_err());
        assert!(split_frontmatter("").is_err());
    }
}
