//! Structural JSON comparison and the reviewed normalisation of volatile fields.
//!
//! Object key order is ignored (a JSON object is unordered); array order is compared, because
//! Jenkins lists such as `builds` are ordered. Numbers compare as `serde_json` values, so `1`
//! and `1.0` differ, as they would to a client that reads the text.

use serde::Serialize;
use serde_json::Value;

/// Value written in place of a normalised field.
pub const NORMALISED: &str = "<normalised by jr-diff>";
/// Most differences listed per step; the total is still counted.
pub const MAX_REPORTED: usize = 100;
/// Longest rendering of one value in a report, in characters.
const MAX_VALUE_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Any,
    Key(String),
}

/// A JSON Pointer (RFC 6901) in which a segment `*` matches any one key or array index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerPattern {
    segments: Vec<Segment>,
}

impl PointerPattern {
    /// Parses a pattern. It must start with `/`; `~0` and `~1` are the RFC 6901 escapes.
    pub fn parse(text: &str) -> Result<Self, String> {
        let Some(rest) = text.strip_prefix('/') else {
            return Err(format!("pointer {text:?} must start with '/'"));
        };
        let mut segments = Vec::new();
        for raw in rest.split('/') {
            if raw == "*" {
                segments.push(Segment::Any);
                continue;
            }
            let mut key = String::with_capacity(raw.len());
            let mut chars = raw.chars();
            while let Some(c) = chars.next() {
                if c == '~' {
                    match chars.next() {
                        Some('0') => key.push('~'),
                        Some('1') => key.push('/'),
                        _ => return Err(format!("pointer {text:?}: '~' must be ~0 or ~1")),
                    }
                } else {
                    key.push(c);
                }
            }
            segments.push(Segment::Key(key));
        }
        Ok(Self { segments })
    }

    /// True when a segment is `*`.
    pub fn has_wildcard(&self) -> bool {
        self.segments.contains(&Segment::Any)
    }

    /// The value at this pointer, when it has no wildcard and the value exists.
    pub fn lookup<'a>(&self, value: &'a Value) -> Option<&'a Value> {
        let mut v = value;
        for s in &self.segments {
            let Segment::Key(k) = s else { return None };
            v = match v {
                Value::Object(m) => m.get(k)?,
                Value::Array(a) => a.get(k.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(v)
    }
}

/// Replaces every field matched by `patterns` with [`NORMALISED`]. A field missing on one
/// side stays missing, so normalising never hides an absent field.
pub fn normalise(value: &mut Value, patterns: &[PointerPattern]) {
    for p in patterns {
        apply(value, &p.segments);
    }
}

fn apply(value: &mut Value, segments: &[Segment]) {
    let Some((first, rest)) = segments.split_first() else {
        *value = Value::String(NORMALISED.to_owned());
        return;
    };
    match (value, first) {
        (Value::Object(map), Segment::Any) => map.values_mut().for_each(|v| apply(v, rest)),
        (Value::Object(map), Segment::Key(k)) => {
            if let Some(v) = map.get_mut(k) {
                apply(v, rest);
            }
        }
        (Value::Array(items), Segment::Any) => items.iter_mut().for_each(|v| apply(v, rest)),
        (Value::Array(items), Segment::Key(k)) => {
            if let Some(v) = k.parse::<usize>().ok().and_then(|i| items.get_mut(i)) {
                apply(v, rest);
            }
        }
        _ => {}
    }
}

/// What differs at one location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JsonDifferenceKind {
    /// Present on both sides with different values (or types).
    Changed {
        /// Left value, compact and truncated.
        left: String,
        /// Right value, compact and truncated.
        right: String,
    },
    /// Only the left side has this key.
    OnlyLeft {
        /// Left value, compact and truncated.
        left: String,
    },
    /// Only the right side has this key.
    OnlyRight {
        /// Right value, compact and truncated.
        right: String,
    },
    /// The arrays have different lengths (common elements are compared too).
    ArrayLength {
        /// Left length.
        left: usize,
        /// Right length.
        right: usize,
    },
}

/// One difference, located by a JSON Pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JsonDifference {
    /// JSON Pointer (RFC 6901) to the location; empty for the whole document.
    pub pointer: String,
    /// What differs.
    #[serde(flatten)]
    pub kind: JsonDifferenceKind,
}

/// All differences between two documents: the first [`MAX_REPORTED`] in document order, and
/// the total count.
pub fn diff_json(left: &Value, right: &Value) -> (Vec<JsonDifference>, usize) {
    let mut out = Vec::new();
    let mut total = 0;
    let mut path = Vec::new();
    walk(left, right, &mut path, &mut out, &mut total);
    (out, total)
}

fn walk(
    left: &Value,
    right: &Value,
    path: &mut Vec<String>,
    out: &mut Vec<JsonDifference>,
    total: &mut usize,
) {
    match (left, right) {
        (Value::Object(l), Value::Object(r)) => {
            // Sorted keys: deterministic output whatever map order serde_json was built with.
            let mut keys: Vec<&String> = l.keys().chain(r.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                path.push(k.clone());
                match (l.get(k), r.get(k)) {
                    (Some(a), Some(b)) => walk(a, b, path, out, total),
                    (Some(a), None) => {
                        let kind = JsonDifferenceKind::OnlyLeft { left: render(a) };
                        record(path, kind, out, total);
                    }
                    (None, Some(b)) => {
                        let kind = JsonDifferenceKind::OnlyRight { right: render(b) };
                        record(path, kind, out, total);
                    }
                    (None, None) => {}
                }
                path.pop();
            }
        }
        (Value::Array(l), Value::Array(r)) => {
            if l.len() != r.len() {
                let kind = JsonDifferenceKind::ArrayLength {
                    left: l.len(),
                    right: r.len(),
                };
                record(path, kind, out, total);
            }
            for (i, (a, b)) in l.iter().zip(r.iter()).enumerate() {
                path.push(i.to_string());
                walk(a, b, path, out, total);
                path.pop();
            }
        }
        (a, b) => {
            if a != b {
                let kind = JsonDifferenceKind::Changed {
                    left: render(a),
                    right: render(b),
                };
                record(path, kind, out, total);
            }
        }
    }
}

fn record(
    path: &[String],
    kind: JsonDifferenceKind,
    out: &mut Vec<JsonDifference>,
    total: &mut usize,
) {
    *total = total.saturating_add(1);
    if out.len() < MAX_REPORTED {
        out.push(JsonDifference {
            pointer: pointer(path),
            kind,
        });
    }
}

fn pointer(path: &[String]) -> String {
    let mut s = String::new();
    for p in path {
        s.push('/');
        s.push_str(&p.replace('~', "~0").replace('/', "~1"));
    }
    s
}

fn render(v: &Value) -> String {
    let full = v.to_string();
    if full.chars().count() <= MAX_VALUE_CHARS {
        full
    } else {
        let mut s: String = full.chars().take(MAX_VALUE_CHARS).collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    #[allow(clippy::many_single_char_names)]
    fn key_order_is_ignored_array_order_is_not() {
        let a: Value = serde_json::from_str(r#"{"a":1,"b":[1,2]}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"b":[1,2],"a":1}"#).unwrap();
        assert_eq!(diff_json(&a, &b).1, 0);
        let c = json!({"a": 1, "b": [2, 1]});
        let (d, n) = diff_json(&a, &c);
        assert_eq!(n, 2);
        assert_eq!(d[0].pointer, "/b/0");
    }

    #[test]
    fn missing_keys_and_lengths_are_reported() {
        let (d, n) = diff_json(&json!({"a": 1, "l": [1]}), &json!({"b": 1, "l": [1, 2]}));
        assert_eq!(n, 3);
        assert_eq!(d[0].kind, JsonDifferenceKind::OnlyLeft { left: "1".into() });
        assert_eq!(d[1].pointer, "/b");
        assert_eq!(
            d[2].kind,
            JsonDifferenceKind::ArrayLength { left: 1, right: 2 }
        );
    }

    #[test]
    fn pointer_escapes_round_trip() {
        let (d, _) = diff_json(&json!({"a/b~c": 1}), &json!({"a/b~c": 2}));
        assert_eq!(d[0].pointer, "/a~1b~0c");
        let p = PointerPattern::parse("/a~1b~0c").unwrap();
        let mut v = json!({"a/b~c": 1});
        normalise(&mut v, &[p]);
        assert_eq!(v, json!({"a/b~c": NORMALISED}));
    }

    #[test]
    #[allow(clippy::many_single_char_names)]
    fn wildcard_normalises_every_element_but_not_missing_fields() {
        let p = PointerPattern::parse("/builds/*/url").unwrap();
        let mut l = json!({"builds": [{"url": "http://a/1"}, {"url": "http://a/2"}]});
        let mut r = json!({"builds": [{"url": "http://b/1"}, {"n": 2}]});
        normalise(&mut l, std::slice::from_ref(&p));
        normalise(&mut r, &[p]);
        let (d, n) = diff_json(&l, &r);
        assert_eq!(n, 2, "{d:?}");
        assert!(d.iter().all(|x| x.pointer.starts_with("/builds/1/")));
    }

    #[test]
    fn index_segment_and_bad_patterns() {
        let mut v = json!([1, 2, 3]);
        normalise(&mut v, &[PointerPattern::parse("/1").unwrap()]);
        assert_eq!(v, json!([1, NORMALISED, 3]));
        assert!(PointerPattern::parse("a").is_err());
        assert!(PointerPattern::parse("/a~2").is_err());
        assert!(PointerPattern::parse("/a~").is_err());
    }

    #[test]
    fn report_is_capped_but_total_is_counted() {
        let l = Value::Array((0..150).map(|i| json!(i)).collect());
        let r = Value::Array((0..150).map(|i| json!(i + 1)).collect());
        let (d, n) = diff_json(&l, &r);
        assert_eq!(d.len(), MAX_REPORTED);
        assert_eq!(n, 150);
    }

    #[test]
    fn long_values_are_truncated() {
        let long = "x".repeat(500);
        let (d, _) = diff_json(&json!(long), &json!("y"));
        let JsonDifferenceKind::Changed { left, .. } = &d[0].kind else {
            panic!("{d:?}")
        };
        assert!(left.chars().count() <= MAX_VALUE_CHARS + 1);
    }
}
