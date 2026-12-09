//! A little CSS: `style` attribute declarations and `<style>` sheets with simple selectors.
//!
//! Selectors: type, universal, `#id`, `.class`, `[attr]`, `[attr=value]`, `:first-child`,
//! compounds of those, and the descendant (space) and child (`>`) combinators, in comma lists.
//! Anything else (other pseudo-classes, `+`, `~`, at-rules) drops that selector or rule, with a
//! warning from the caller.

use crate::xml::{Document, NodeId};

/// One `name: value` declaration.
#[derive(Debug, Clone, PartialEq)]
pub struct Decl<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub important: bool,
}

/// Declarations of a `style` attribute or a rule body. Comments must already be gone.
pub fn declarations(s: &str) -> Vec<Decl<'_>> {
    let mut out = Vec::new();
    for part in s.split(';') {
        let Some((name, value)) = part.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let mut value = value.trim();
        let mut important = false;
        if let Some(i) = value.rfind('!')
            && value[i + 1..].trim().eq_ignore_ascii_case("important")
        {
            important = true;
            value = value[..i].trim_end();
        }
        if !name.is_empty() && !value.is_empty() {
            out.push(Decl {
                name,
                value,
                important,
            });
        }
    }
    out
}

/// `s` without `/* ... */` comments (borrowed when it has none).
pub fn strip_comments(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains("/*") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

#[derive(Debug, Clone, PartialEq)]
enum Simple {
    Type(String),
    Id(String),
    Class(String),
    Attr(String, Option<String>),
    FirstChild,
}

/// A compound selector and the combinator joining it to the compound on its left.
#[derive(Debug, Clone, PartialEq)]
struct Compound {
    parts: Vec<Simple>,
    /// How this compound relates to the previous (left) one: `Some(true)` child, `Some(false)`
    /// descendant, `None` for the leftmost.
    child_of_prev: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    compounds: Vec<Compound>,
    /// (ids, classes and attributes, types) packed for ordering.
    pub specificity: u32,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selector: Selector,
    pub decls: Vec<(String, String, bool)>,
    /// Source order, for ties.
    pub order: usize,
}

/// Parse a style sheet. Returns its rules and a list of things it skipped.
pub fn sheet(text: &str) -> (Vec<Rule>, Vec<String>) {
    let text = strip_comments(text);
    let mut rules = Vec::new();
    let mut skipped = Vec::new();
    let mut rest: &str = &text;
    while let Some(open) = rest.find('{') {
        let prelude = rest[..open].trim();
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        if prelude.starts_with('@') {
            skipped.push(format!("CSS at-rule {prelude}"));
            continue;
        }
        let decls: Vec<_> = declarations(body)
            .into_iter()
            .map(|d| (d.name.to_string(), d.value.to_string(), d.important))
            .collect();
        for sel in prelude.split(',') {
            match selector(sel.trim()) {
                Some(selector) => rules.push(Rule {
                    selector,
                    decls: decls.clone(),
                    order: rules.len(),
                }),
                None => skipped.push(format!("CSS selector `{}`", sel.trim())),
            }
        }
    }
    (rules, skipped)
}

fn selector(s: &str) -> Option<Selector> {
    if s.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let mut compounds: Vec<Compound> = Vec::new();
    let mut i = 0;
    let mut pending: Option<bool> = None;
    let ident = |i: &mut usize| {
        let start = *i;
        while *i < b.len()
            && (b[*i].is_ascii_alphanumeric() || matches!(b[*i], b'-' | b'_') || b[*i] >= 0x80)
        {
            *i += 1;
        }
        (*i > start).then(|| s[start..*i].to_string())
    };
    while i < b.len() {
        // Combinators.
        let mut saw_space = false;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
            saw_space = true;
        }
        if i < b.len() && b[i] == b'>' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            pending = Some(true);
        } else if saw_space && !compounds.is_empty() {
            pending = Some(false);
        }
        if i >= b.len() {
            return None;
        }
        let mut parts = Vec::new();
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
            match b[i] {
                b'*' => i += 1,
                b'#' => {
                    i += 1;
                    parts.push(Simple::Id(ident(&mut i)?));
                }
                b'.' => {
                    i += 1;
                    parts.push(Simple::Class(ident(&mut i)?));
                }
                b'[' => {
                    let end = s[i..].find(']')? + i;
                    let inner = &s[i + 1..end];
                    let part = match inner.split_once('=') {
                        Some((n, v)) => {
                            let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                            if n.ends_with(['~', '|', '^', '$', '*']) {
                                return None;
                            }
                            Simple::Attr(n.trim().to_string(), Some(v.to_string()))
                        }
                        None => Simple::Attr(inner.trim().to_string(), None),
                    };
                    parts.push(part);
                    i = end + 1;
                }
                b':' => {
                    if s[i..].starts_with(":first-child") {
                        parts.push(Simple::FirstChild);
                        i += ":first-child".len();
                    } else {
                        return None;
                    }
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    parts.push(Simple::Type(ident(&mut i)?));
                }
                _ => return None,
            }
        }
        let child_of_prev = if compounds.is_empty() {
            None
        } else {
            Some(pending.unwrap_or(false))
        };
        compounds.push(Compound {
            parts,
            child_of_prev,
        });
        pending = None;
    }
    if compounds.is_empty() {
        return None;
    }
    let (mut a, mut bb, mut c) = (0u32, 0u32, 0u32);
    for p in compounds.iter().flat_map(|c| &c.parts) {
        match p {
            Simple::Id(_) => a += 1,
            Simple::Class(_) | Simple::Attr(..) | Simple::FirstChild => bb += 1,
            Simple::Type(_) => c += 1,
        }
    }
    Some(Selector {
        compounds,
        specificity: (a << 16) | (bb << 8) | c,
    })
}

impl Selector {
    pub fn matches(&self, doc: &Document, id: NodeId) -> bool {
        match_from(doc, &self.compounds, self.compounds.len() - 1, id)
    }
}

fn match_from(doc: &Document, cs: &[Compound], k: usize, id: NodeId) -> bool {
    if !compound_matches(doc, &cs[k], id) {
        return false;
    }
    let Some(child) = cs[k].child_of_prev else {
        return true;
    };
    let mut p = doc.node(id).parent;
    while p != u32::MAX && doc.is_element(p) {
        if match_from(doc, cs, k - 1, p) {
            return true;
        }
        if child {
            return false;
        }
        p = doc.node(p).parent;
    }
    false
}

fn compound_matches(doc: &Document, c: &Compound, id: NodeId) -> bool {
    c.parts.iter().all(|p| match p {
        Simple::Type(t) => doc.name(id) == t,
        Simple::Id(v) => doc.attr(id, "id") == Some(v),
        Simple::Class(v) => doc
            .attr(id, "class")
            .is_some_and(|cl| cl.split_ascii_whitespace().any(|x| x == v)),
        Simple::Attr(n, v) => match (doc.attr(id, n), v) {
            (Some(_), None) => true,
            (Some(a), Some(v)) => a == v,
            _ => false,
        },
        Simple::FirstChild => {
            let parent = doc.node(id).parent;
            parent != u32::MAX && doc.children(parent).find(|&c| doc.is_element(c)) == Some(id)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_attribute() {
        let d = declarations("fill: red ; stroke:blue!important; bad; :x");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].name, "fill");
        assert_eq!(d[0].value, "red");
        assert!(d[1].important);
        assert_eq!(strip_comments("a/* x */b/*"), "ab");
    }

    #[test]
    fn selectors_match() {
        let doc = Document::parse(r#"<svg><g class="a b"><rect id="r" x="1"/></g><circle/></svg>"#)
            .unwrap();
        let svg = doc.root_element().unwrap();
        let g = doc.children(svg).next().unwrap();
        let rect = doc.children(g).next().unwrap();
        let (rules, skipped) = sheet(
            "rect{fill:red} .b rect, svg > rect {x:1} #r{} [x=\"1\"]{} g:first-child{} a + b{} @media x {}",
        );
        assert_eq!(skipped.len(), 2);
        let m: Vec<bool> = rules
            .iter()
            .map(|r| r.selector.matches(&doc, rect))
            .collect();
        assert_eq!(m, [true, true, false, true, true, false]);
        assert!(rules[5].selector.matches(&doc, g));
        assert!(rules[2].selector.specificity > rules[0].selector.specificity);
    }
}
