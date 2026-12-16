//! A minimal XML writer with the layout Jenkins' `XStream` output uses: an XML 1.1 declaration,
//! two-space indentation, and no newline after the root element.

use std::fmt::Write as _;

/// The declaration Jenkins writes at the top of every XML file it saves.
pub const DECLARATION: &str = "<?xml version='1.1' encoding='UTF-8'?>";

/// Escapes text for element content and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Builds one XML document.
#[derive(Debug)]
pub struct Xml {
    out: String,
    depth: usize,
}

impl Xml {
    /// Starts a document with [`DECLARATION`].
    pub fn new() -> Self {
        Self::with_declaration(DECLARATION)
    }

    /// Starts a document with another declaration (some plugins write double quotes).
    pub fn with_declaration(declaration: &str) -> Self {
        Self {
            out: declaration.to_owned(),
            depth: 0,
        }
    }

    fn line(&mut self) {
        self.out.push('\n');
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
    }

    fn tag(&mut self, name: &str, attrs: &[(&str, &str)], close: &str) {
        self.line();
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs {
            // Writing to a String cannot fail.
            let _ = write!(self.out, " {k}=\"{}\"", escape(v));
        }
        self.out.push_str(close);
    }

    /// Opens an element that will have children.
    pub fn open(&mut self, name: &str, attrs: &[(&str, &str)]) -> &mut Self {
        self.tag(name, attrs, ">");
        self.depth += 1;
        self
    }

    /// Closes the innermost open element.
    pub fn close(&mut self, name: &str) -> &mut Self {
        self.depth = self.depth.saturating_sub(1);
        self.line();
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
        self
    }

    /// An element with text content (escaped). Empty text gives `<name></name>`, as `XStream`
    /// writes empty strings.
    pub fn leaf(&mut self, name: &str, text: &str) -> &mut Self {
        self.line();
        let _ = write!(self.out, "<{name}>{}</{name}>", escape(text));
        self
    }

    /// An empty element: `<name attr="..."/>`.
    pub fn empty(&mut self, name: &str, attrs: &[(&str, &str)]) -> &mut Self {
        self.tag(name, attrs, "/>");
        self
    }

    /// The finished document.
    pub fn finish(self) -> String {
        self.out
    }
}

impl Default for Xml {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_xstream() {
        let mut x = Xml::new();
        x.open("project", &[])
            .leaf("description", "")
            .empty("scm", &[("class", "hudson.scm.NullSCM")])
            .leaf("command", "echo \"a<b\" & 'c'")
            .close("project");
        assert_eq!(
            x.finish(),
            "<?xml version='1.1' encoding='UTF-8'?>\n<project>\n  <description></description>\n  \
             <scm class=\"hudson.scm.NullSCM\"/>\n  \
             <command>echo &quot;a&lt;b&quot; &amp; &apos;c&apos;</command>\n</project>"
        );
    }
}
