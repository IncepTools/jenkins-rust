//! Reviewed normalisation of volatile text: `regex` rules over `text` bodies, CLI standard
//! error and compared header values.
//!
//! The replacement is always [`NORMALISED`], never a scenario-supplied string, so a rule can
//! only blank a value out; it cannot rewrite one side to look like the other.

use regex::bytes::Regex;

use crate::json_diff::NORMALISED;

/// Longest pattern accepted, in bytes.
pub const MAX_PATTERN_BYTES: usize = 1024;
/// Compiled-program size limit; `regex` matches in linear time, this bounds memory.
const SIZE_LIMIT: usize = 1 << 20;

/// One compiled `regex` rule.
#[derive(Debug, Clone)]
pub struct TextRule {
    re: Regex,
}

impl TextRule {
    /// Compiles a rule. An empty pattern, or one that can match the empty string, is refused:
    /// it would insert markers everywhere and hide nothing useful.
    pub fn new(pattern: &str) -> Result<Self, String> {
        if pattern.is_empty() || pattern.len() > MAX_PATTERN_BYTES {
            return Err(format!("regex must be 1 to {MAX_PATTERN_BYTES} bytes long"));
        }
        let re = regex::bytes::RegexBuilder::new(pattern)
            .size_limit(SIZE_LIMIT)
            .build()
            .map_err(|e| format!("regex {pattern:?}: {e}"))?;
        if re.is_match(b"") {
            return Err(format!("regex {pattern:?} matches the empty string"));
        }
        Ok(Self { re })
    }

    /// Replaces each match (or its first capture group, when the pattern has one).
    fn apply(&self, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        let mut last = 0;
        for caps in self.re.captures_iter(input) {
            let Some(m) = caps.get(1).or_else(|| caps.get(0)) else {
                continue;
            };
            if let Some(before) = input.get(last..m.start()) {
                out.extend_from_slice(before);
            }
            out.extend_from_slice(NORMALISED.as_bytes());
            last = m.end();
        }
        if let Some(rest) = input.get(last..) {
            out.extend_from_slice(rest);
        }
        out
    }
}

/// Applies every rule, in order.
pub fn normalise_text(input: &[u8], rules: &[TextRule]) -> Vec<u8> {
    let mut v = input.to_vec();
    for r in rules {
        v = r.apply(&v);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(input: &str, rules: &[&str]) -> String {
        let rules: Vec<TextRule> = rules.iter().map(|r| TextRule::new(r).unwrap()).collect();
        String::from_utf8(normalise_text(input.as_bytes(), &rules)).unwrap()
    }

    #[test]
    fn whole_match_is_replaced() {
        assert_eq!(
            n("at 12:00:01 and 13:14:15.", &[r"\d\d:\d\d:\d\d"]),
            format!("at {NORMALISED} and {NORMALISED}.")
        );
    }

    #[test]
    fn first_group_is_replaced_and_context_kept() {
        assert_eq!(
            n(
                r#"<a data-crumb-value="abc123">"#,
                &[r#"data-crumb-value="([0-9a-f]+)""#]
            ),
            format!(r#"<a data-crumb-value="{NORMALISED}">"#)
        );
    }

    #[test]
    fn text_outside_the_match_is_untouched() {
        // The rule hides the crumb only: a different word next to it still differs.
        let rule = &[r#"crumb="([0-9a-f]+)""#];
        assert_ne!(n(r#"ok crumb="aa""#, rule), n(r#"KO crumb="bb""#, rule));
        assert_eq!(n(r#"ok crumb="aa""#, rule), n(r#"ok crumb="bb""#, rule));
    }

    #[test]
    fn non_utf8_input_is_fine() {
        let r = TextRule::new("x+").unwrap();
        assert_eq!(
            normalise_text(b"\xff\xfexx\xff", &[r]),
            [b"\xff\xfe".as_slice(), NORMALISED.as_bytes(), b"\xff"].concat()
        );
    }

    #[test]
    fn bad_patterns_are_refused() {
        assert!(TextRule::new("").is_err());
        assert!(TextRule::new("a*").is_err(), "matches the empty string");
        assert!(TextRule::new("(").is_err());
        assert!(TextRule::new(&"a".repeat(MAX_PATTERN_BYTES + 1)).is_err());
    }
}
