//! A small XML reader: the part of XML 1.0 that SVG files use.
//!
//! It reads UTF-8 text into a flat arena of nodes. It understands elements and attributes, the
//! five predefined entities and numeric character references, CDATA sections, comments,
//! processing instructions, and a DOCTYPE's internal subset, whose `<!ENTITY name "value">`
//! declarations it expands (in text, even when the value holds markup, and in attribute values).
//! Namespaces are resolved only as far as SVG needs: an element in the SVG namespace gets its
//! local name, an element in any other namespace keeps its prefixed name (so it is unknown to
//! the converter), and attributes in the XLink namespace are named `xlink:<local>`.
//!
//! Text and attribute values borrow from the input when they hold no reference, so a typical
//! file allocates only its node and attribute arrays.

use std::borrow::Cow;
use std::fmt;

pub const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
/// The name given to elements outside the SVG namespace.
pub const FOREIGN: &str = "#foreign";

/// Entities expand inside entities at most this deep (guards against "billion laughs").
const MAX_ENTITY_DEPTH: u32 = 4;
/// Entity references may expand to at most this many bytes in total (counted at every nesting
/// level), plus [`EXPANSION_PER_INPUT_BYTE`] times the input length. This bounds both expanded
/// text and the nodes that entities holding markup create.
const EXPANSION_ALLOWANCE: usize = 1 << 20;
const EXPANSION_PER_INPUT_BYTE: usize = 16;
/// Elements nest at most this deep; deeper input is an error, not a stack overflow.
pub const MAX_DEPTH: usize = 1024;

/// Why parsing stopped, and where (a byte offset into the input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XmlError {
    pub offset: usize,
    pub reason: &'static str,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "XML error at byte {}: {}", self.offset, self.reason)
    }
}

impl std::error::Error for XmlError {}

/// A node id: an index into [`Document::nodes`]. The root (the document itself) is 0.
pub type NodeId = u32;
const NONE: NodeId = u32::MAX;

#[derive(Debug, Clone)]
pub struct Attr<'a> {
    pub name: &'a str,
    pub value: Cow<'a, str>,
}

#[derive(Debug, Clone)]
pub enum Kind<'a> {
    Root,
    /// `name` is the local name for SVG elements, else the name as written. `attrs` indexes
    /// [`Document::attrs`].
    Element {
        name: &'a str,
        attrs: (u32, u32),
    },
    Text(Cow<'a, str>),
}

#[derive(Debug, Clone)]
pub struct Node<'a> {
    pub kind: Kind<'a>,
    pub parent: NodeId,
    first_child: NodeId,
    last_child: NodeId,
    next_sibling: NodeId,
}

#[derive(Debug, Default)]
pub struct Document<'a> {
    pub nodes: Vec<Node<'a>>,
    pub attrs: Vec<Attr<'a>>,
}

impl<'a> Document<'a> {
    pub fn parse(text: &'a str) -> Result<Self, XmlError> {
        let mut p = Parser {
            doc: Document {
                nodes: Vec::with_capacity(text.len() / 48 + 4),
                attrs: Vec::with_capacity(text.len() / 16 + 4),
            },
            entities: Vec::new(),
            ns: Vec::new(),
            open: vec![(0, "")],
            seen_root: false,
            raw: Vec::new(),
            budget: std::cell::Cell::new(
                text.len()
                    .saturating_mul(EXPANSION_PER_INPUT_BYTE)
                    .saturating_add(EXPANSION_ALLOWANCE),
            ),
        };
        p.doc.nodes.push(Node {
            kind: Kind::Root,
            parent: NONE,
            first_child: NONE,
            last_child: NONE,
            next_sibling: NONE,
        });
        p.content(text, 0, 0, true)?;
        if p.open.len() != 1 {
            return Err(XmlError {
                offset: text.len(),
                reason: "unclosed element",
            });
        }
        if !p.seen_root {
            return Err(XmlError {
                offset: text.len(),
                reason: "no root element",
            });
        }
        Ok(p.doc)
    }

    /// The first element child of the document.
    pub fn root_element(&self) -> Option<NodeId> {
        self.children(0).find(|&c| self.is_element(c))
    }

    pub fn node(&self, id: NodeId) -> &Node<'a> {
        &self.nodes[id as usize]
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.node(id).kind, Kind::Element { .. })
    }

    /// The element's name, or "" for other nodes.
    pub fn name(&self, id: NodeId) -> &'a str {
        match self.node(id).kind {
            Kind::Element { name, .. } => name,
            _ => "",
        }
    }

    pub fn attrs(&self, id: NodeId) -> &[Attr<'a>] {
        match self.node(id).kind {
            Kind::Element { attrs: (a, b), .. } => &self.attrs[a as usize..b as usize],
            _ => &[],
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.attrs(id)
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_ref())
    }

    pub fn children(&self, id: NodeId) -> Children<'_, 'a> {
        Children {
            doc: self,
            next: self.node(id).first_child,
        }
    }

    /// The text of the node's text children, joined.
    pub fn text(&self, id: NodeId) -> String {
        let mut s = String::new();
        for c in self.children(id) {
            if let Kind::Text(t) = &self.node(c).kind {
                s.push_str(t);
            }
        }
        s
    }
}

pub struct Children<'d, 'a> {
    doc: &'d Document<'a>,
    next: NodeId,
}

impl Iterator for Children<'_, '_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if self.next == NONE {
            return None;
        }
        let id = self.next;
        self.next = self.doc.node(id).next_sibling;
        Some(id)
    }
}

struct Parser<'a> {
    doc: Document<'a>,
    entities: Vec<(&'a str, &'a str)>,
    /// In-scope namespace bindings: (prefix, uri, element depth that declared it). The default
    /// namespace has the prefix "".
    ns: Vec<(&'a str, Cow<'a, str>, usize)>,
    /// Open elements and the names they were written with (for the end tag), innermost last;
    /// the document (0) is first.
    open: Vec<(NodeId, &'a str)>,
    seen_root: bool,
    /// A start tag's attributes before namespace resolution (reused between tags).
    raw: Vec<(&'a str, usize, &'a str)>,
    /// Entity bytes still allowed to expand (see `EXPANSION_ALLOWANCE`).
    budget: std::cell::Cell<usize>,
}

fn err<T>(offset: usize, reason: &'static str) -> Result<T, XmlError> {
    Err(XmlError { offset, reason })
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.') || b >= 0x80
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

impl<'a> Parser<'a> {
    /// Parse `text` as content. `base` is its offset in the original input (for errors);
    /// `depth` is the entity expansion depth; `top` is true for the document itself, where a
    /// prolog (XML declaration, DOCTYPE) may appear.
    fn content(
        &mut self,
        text: &'a str,
        base: usize,
        depth: u32,
        top: bool,
    ) -> Result<(), XmlError> {
        let mut i = 0;
        let mut text_start = 0;
        while let Some(k) = text[i..].find('<') {
            i += k;
            self.flush_text(&text[text_start..i], base + text_start, depth)?;
            i = self.markup(text, i, base, top)?;
            text_start = i;
        }
        self.flush_text(&text[text_start..], base + text_start, depth)
    }

    /// Markup at `text[i] == '<'`. Returns the index just past it.
    fn markup(
        &mut self,
        text: &'a str,
        i: usize,
        base: usize,
        top: bool,
    ) -> Result<usize, XmlError> {
        let rest = &text[i..];
        if let Some(r) = rest.strip_prefix("<!--") {
            let end = r.find("-->").ok_or(XmlError {
                offset: base + i,
                reason: "unclosed comment",
            })?;
            return Ok(i + 4 + end + 3);
        }
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").ok_or(XmlError {
                offset: base + i,
                reason: "unclosed CDATA",
            })?;
            self.push_text(Cow::Borrowed(&r[..end]));
            return Ok(i + 9 + end + 3);
        }
        if rest.starts_with("<?") {
            let end = rest.find("?>").ok_or(XmlError {
                offset: base + i,
                reason: "unclosed processing instruction",
            })?;
            return Ok(i + end + 2);
        }
        if rest.starts_with("<!DOCTYPE") {
            if !top || self.seen_root {
                return err(base + i, "misplaced DOCTYPE");
            }
            return self.doctype(text, i, base);
        }
        if rest.starts_with("</") {
            return self.end_tag(text, i, base);
        }
        self.start_tag(text, i, base)
    }

    fn doctype(&mut self, text: &'a str, i: usize, base: usize) -> Result<usize, XmlError> {
        let b = text.as_bytes();
        let mut j = i + 9;
        // External id and name: up to '[' or '>'.
        while j < b.len() && b[j] != b'[' && b[j] != b'>' {
            if b[j] == b'"' || b[j] == b'\'' {
                j = skip_quoted(b, j).ok_or(XmlError {
                    offset: base + j,
                    reason: "unclosed quote",
                })?;
            } else {
                j += 1;
            }
        }
        if j < b.len() && b[j] == b'[' {
            j += 1;
            // Internal subset.
            loop {
                while j < b.len() && is_space(b[j]) {
                    j += 1;
                }
                if j >= b.len() {
                    return err(base + i, "unclosed DOCTYPE");
                }
                if b[j] == b']' {
                    j += 1;
                    break;
                }
                // `j` can stop inside a multi-byte character (the text skipped below goes byte
                // by byte): then nothing here matches and the skip goes on.
                let rest = text.get(j..).unwrap_or("");
                if rest.starts_with("<!--") {
                    let end = rest.find("-->").ok_or(XmlError {
                        offset: base + j,
                        reason: "unclosed comment",
                    })?;
                    j += end + 3;
                } else if rest.starts_with("<!ENTITY") {
                    j = self.entity_decl(text, j + 8, base)?;
                } else if rest.starts_with('<') {
                    // Other declarations (ELEMENT, ATTLIST, ...): skipped.
                    let mut k = j + 1;
                    while k < b.len() && b[k] != b'>' {
                        if b[k] == b'"' || b[k] == b'\'' {
                            k = skip_quoted(b, k).ok_or(XmlError {
                                offset: base + k,
                                reason: "unclosed quote",
                            })?;
                        } else {
                            k += 1;
                        }
                    }
                    j = k + 1;
                } else {
                    // Parameter entity references and other text: skip a byte.
                    j += 1;
                }
            }
        }
        while j < b.len() && b[j] != b'>' {
            j += 1;
        }
        if j >= b.len() {
            return err(base + i, "unclosed DOCTYPE");
        }
        Ok(j + 1)
    }

    /// `<!ENTITY name "value">` from just after `<!ENTITY`. Returns the index past `>`.
    fn entity_decl(&mut self, text: &'a str, mut j: usize, base: usize) -> Result<usize, XmlError> {
        let b = text.as_bytes();
        while j < b.len() && is_space(b[j]) {
            j += 1;
        }
        let parameter = j < b.len() && b[j] == b'%';
        if parameter {
            j += 1;
            while j < b.len() && is_space(b[j]) {
                j += 1;
            }
        }
        let start = j;
        while j < b.len() && is_name_byte(b[j]) {
            j += 1;
        }
        let name = &text[start..j];
        while j < b.len() && is_space(b[j]) {
            j += 1;
        }
        let mut value = None;
        if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
            let end = skip_quoted(b, j).ok_or(XmlError {
                offset: base + j,
                reason: "unclosed quote",
            })?;
            value = Some(&text[j + 1..end - 1]);
            j = end;
        }
        while j < b.len() && b[j] != b'>' {
            if b[j] == b'"' || b[j] == b'\'' {
                j = skip_quoted(b, j).ok_or(XmlError {
                    offset: base + j,
                    reason: "unclosed quote",
                })?;
            } else {
                j += 1;
            }
        }
        if j >= b.len() {
            return err(base + start, "unclosed ENTITY");
        }
        if let (false, Some(v), false) = (parameter, value, name.is_empty()) {
            // The first declaration wins (XML 1.0, 4.2).
            if !self.entities.iter().any(|(n, _)| *n == name) {
                self.entities.push((name, v));
            }
        }
        Ok(j + 1)
    }

    fn end_tag(&mut self, text: &'a str, i: usize, base: usize) -> Result<usize, XmlError> {
        let b = text.as_bytes();
        let start = i + 2;
        let mut j = start;
        while j < b.len() && is_name_byte(b[j]) {
            j += 1;
        }
        let qname = &text[start..j];
        while j < b.len() && is_space(b[j]) {
            j += 1;
        }
        if j >= b.len() || b[j] != b'>' {
            return err(base + i, "bad end tag");
        }
        let Some(&(_, open)) = self.open.last().filter(|_| self.open.len() > 1) else {
            return err(base + i, "end tag with no open element");
        };
        if open != qname {
            return err(base + i, "mismatched end tag");
        }
        self.close();
        Ok(j + 1)
    }

    fn close(&mut self) {
        let depth = self.open.len();
        self.open.pop();
        while self.ns.last().is_some_and(|n| n.2 >= depth) {
            self.ns.pop();
        }
    }

    fn start_tag(&mut self, text: &'a str, i: usize, base: usize) -> Result<usize, XmlError> {
        let b = text.as_bytes();
        let start = i + 1;
        let mut j = start;
        while j < b.len() && is_name_byte(b[j]) {
            j += 1;
        }
        if j == start {
            return err(base + i, "bad tag");
        }
        let qname = &text[start..j];
        if self.open.len() == 1 && self.seen_root {
            return err(base + i, "second root element");
        }
        if self.open.len() > MAX_DEPTH {
            return err(base + i, "elements nest too deep");
        }
        let depth = self.open.len() + 1;
        let attrs_start = self.doc.attrs.len();
        let mut raw = std::mem::take(&mut self.raw);
        raw.clear();
        let self_closing;
        loop {
            let had_space = j < b.len() && is_space(b[j]);
            while j < b.len() && is_space(b[j]) {
                j += 1;
            }
            if j >= b.len() {
                return err(base + i, "unclosed tag");
            }
            if b[j] == b'>' {
                self_closing = false;
                j += 1;
                break;
            }
            if b[j] == b'/' {
                if b.get(j + 1) != Some(&b'>') {
                    return err(base + j, "bad tag");
                }
                self_closing = true;
                j += 2;
                break;
            }
            if !had_space {
                return err(base + j, "attributes need a space between them");
            }
            let ns = j;
            while j < b.len() && is_name_byte(b[j]) {
                j += 1;
            }
            if j == ns {
                return err(base + j, "bad attribute name");
            }
            let name = &text[ns..j];
            while j < b.len() && is_space(b[j]) {
                j += 1;
            }
            if j >= b.len() || b[j] != b'=' {
                return err(base + j, "attribute without a value");
            }
            j += 1;
            while j < b.len() && is_space(b[j]) {
                j += 1;
            }
            if j >= b.len() || (b[j] != b'"' && b[j] != b'\'') {
                return err(base + j, "unquoted attribute value");
            }
            let end = skip_quoted(b, j).ok_or(XmlError {
                offset: base + j,
                reason: "unclosed attribute value",
            })?;
            let value = &text[j + 1..end - 1];
            if raw.iter().any(|r| r.0 == name) {
                self.raw = raw;
                return err(base + ns, "duplicate attribute");
            }
            raw.push((name, base + j + 1, value));
            j = end;
        }
        // Namespace declarations first, so the element's own prefix can use them.
        for &(name, off, value) in &raw {
            if name == "xmlns" {
                self.ns.push(("", self.attr_value(value, off)?, depth));
            } else if let Some(p) = name.strip_prefix("xmlns:") {
                self.ns.push((p, self.attr_value(value, off)?, depth));
            }
        }
        for &(name, off, value) in &raw {
            if name == "xmlns" || name.starts_with("xmlns:") {
                continue;
            }
            let name = match name.split_once(':') {
                Some(("xml", _)) => name,
                Some((p, local)) => match self.lookup(p) {
                    Some(XLINK_NS) => match local {
                        "href" => "xlink:href",
                        _ => name,
                    },
                    Some(SVG_NS) => local,
                    _ => name,
                },
                None => name,
            };
            let value = self.attr_value(value, off)?;
            self.doc.attrs.push(Attr { name, value });
        }
        self.raw = raw;
        let (prefix, local) = match qname.split_once(':') {
            Some((p, l)) => (p, l),
            None => ("", qname),
        };
        let name = match self.lookup(prefix) {
            Some(SVG_NS) => local,
            // No namespace at all: treat as SVG (resvg does the same for a bare `<svg>`).
            None if prefix.is_empty() => local,
            // Another namespace: a name no SVG element has.
            _ => FOREIGN,
        };
        let id = self.push_node(Kind::Element {
            name,
            attrs: (attrs_start as u32, self.doc.attrs.len() as u32),
        });
        if self.open.len() == 1 {
            self.seen_root = true;
        }
        if self_closing {
            while self.ns.last().is_some_and(|n| n.2 >= depth) {
                self.ns.pop();
            }
        } else {
            self.open.push((id, qname));
        }
        Ok(j)
    }

    fn lookup(&self, prefix: &str) -> Option<&str> {
        self.ns
            .iter()
            .rev()
            .find(|n| n.0 == prefix)
            .map(|n| n.1.as_ref())
    }

    /// An attribute value with references expanded and whitespace characters normalised to
    /// spaces (XML 1.0, 3.3.3).
    fn attr_value(&self, value: &'a str, offset: usize) -> Result<Cow<'a, str>, XmlError> {
        if !value
            .bytes()
            .any(|c| matches!(c, b'&' | b'\t' | b'\n' | b'\r' | b'<'))
        {
            return Ok(Cow::Borrowed(value));
        }
        let mut out = String::with_capacity(value.len());
        self.expand_into(value, offset, 0, &mut out, true)?;
        Ok(Cow::Owned(out))
    }

    /// Expand references in `s` into `out`. In attributes, whitespace becomes spaces.
    fn expand_into(
        &self,
        s: &str,
        offset: usize,
        depth: u32,
        out: &mut String,
        attr: bool,
    ) -> Result<(), XmlError> {
        let mut rest = s;
        let mut at = offset;
        while let Some(k) = rest.find(['&', '\t', '\n', '\r', '<']) {
            out.push_str(&rest[..k]);
            let c = rest.as_bytes()[k];
            if c != b'&' {
                if c == b'<' && attr {
                    return err(at + k, "'<' in attribute value");
                }
                out.push(if attr { ' ' } else { c as char });
                rest = &rest[k + 1..];
                at += k + 1;
                continue;
            }
            let semi = rest[k..].find(';').ok_or(XmlError {
                offset: at + k,
                reason: "unterminated reference",
            })?;
            let r = &rest[k + 1..k + semi];
            match self.reference(r) {
                Some(Ok(ch)) => out.push(ch),
                Some(Err(v)) => {
                    if depth >= MAX_ENTITY_DEPTH {
                        return err(at + k, "entities nest too deep");
                    }
                    self.spend(v.len(), at + k)?;
                    self.expand_into(v, at + k, depth + 1, out, attr)?;
                }
                None => return err(at + k, "unknown entity"),
            }
            rest = &rest[k + semi + 1..];
            at += k + semi + 1;
        }
        out.push_str(rest);
        Ok(())
    }

    /// Charge `n` expanded bytes against the expansion budget.
    fn spend(&self, n: usize, offset: usize) -> Result<(), XmlError> {
        // An empty entity still costs a byte, so fan-out of empty entities is bounded too.
        let n = n.max(1);
        match self.budget.get().checked_sub(n) {
            Some(left) => {
                self.budget.set(left);
                Ok(())
            }
            None => err(offset, "entities expand too much"),
        }
    }

    /// A reference's meaning: a character, or a declared entity's raw value.
    fn reference(&self, r: &str) -> Option<Result<char, &'a str>> {
        let ch = match r {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "apos" => '\'',
            "quot" => '"',
            _ => {
                if let Some(n) = r.strip_prefix('#') {
                    let code = match n.strip_prefix('x') {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse::<u32>().ok()?,
                    };
                    return char::from_u32(code).map(Ok);
                }
                return self
                    .entities
                    .iter()
                    .find(|(n, _)| *n == r)
                    .map(|(_, v)| Err(*v));
            }
        };
        Some(Ok(ch))
    }

    /// Character data between markup.
    fn flush_text(&mut self, s: &'a str, offset: usize, depth: u32) -> Result<(), XmlError> {
        if s.is_empty() {
            return Ok(());
        }
        if self.open.len() == 1 {
            // Outside the root element only whitespace is allowed; tolerate anything else.
            return Ok(());
        }
        if !s.contains('&') {
            self.push_text(Cow::Borrowed(s));
            return Ok(());
        }
        // Entities whose value holds markup are parsed as content; others expand to text.
        let mut rest = s;
        let mut at = offset;
        let mut buf = String::new();
        while let Some(k) = rest.find('&') {
            buf.push_str(&rest[..k]);
            let semi = rest[k..].find(';').ok_or(XmlError {
                offset: at + k,
                reason: "unterminated reference",
            })?;
            match self.reference(&rest[k + 1..k + semi]) {
                Some(Ok(ch)) => buf.push(ch),
                Some(Err(v)) => {
                    if depth >= MAX_ENTITY_DEPTH {
                        return err(at + k, "entities nest too deep");
                    }
                    self.spend(v.len(), at + k)?;
                    if v.contains('<') {
                        if !buf.is_empty() {
                            self.push_text(Cow::Owned(std::mem::take(&mut buf)));
                        }
                        let open = self.open.len();
                        self.content(v, at + k, depth + 1, false)?;
                        if self.open.len() != open {
                            return err(at + k, "entity with unbalanced markup");
                        }
                    } else {
                        self.expand_into(v, at + k, depth + 1, &mut buf, false)?;
                    }
                }
                None => return err(at + k, "unknown entity"),
            }
            rest = &rest[k + semi + 1..];
            at += k + semi + 1;
        }
        buf.push_str(rest);
        if !buf.is_empty() {
            self.push_text(Cow::Owned(buf));
        }
        Ok(())
    }

    fn push_text(&mut self, t: Cow<'a, str>) {
        if self.open.len() > 1 {
            self.push_node(Kind::Text(t));
        }
    }

    fn push_node(&mut self, kind: Kind<'a>) -> NodeId {
        let parent = self.open.last().map_or(0, |o| o.0);
        let id = self.doc.nodes.len() as NodeId;
        self.doc.nodes.push(Node {
            kind,
            parent,
            first_child: NONE,
            last_child: NONE,
            next_sibling: NONE,
        });
        let p = &mut self.doc.nodes[parent as usize];
        let last = p.last_child;
        p.last_child = id;
        if last == NONE {
            p.first_child = id;
        } else {
            self.doc.nodes[last as usize].next_sibling = id;
        }
        id
    }
}

/// Index just past the closing quote of the quoted string starting at `b[j]`.
fn skip_quoted(b: &[u8], j: usize) -> Option<usize> {
    let q = b[j];
    let end = b[j + 1..].iter().position(|&c| c == q)?;
    Some(j + 1 + end + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elements(doc: &Document, id: NodeId) -> Vec<String> {
        doc.children(id)
            .filter(|&c| doc.is_element(c))
            .map(|c| doc.name(c).to_string())
            .collect()
    }

    #[test]
    fn elements_attributes_and_text() {
        let doc = Document::parse(
            r#"<?xml version="1.0"?><!-- c --><svg a="1" b='two'><g/><rect x="&lt;&amp;&#65;&#x42;"/>hi<![CDATA[<raw>]]></svg>"#,
        )
        .unwrap();
        let root = doc.root_element().unwrap();
        assert_eq!(doc.name(root), "svg");
        assert_eq!(doc.attr(root, "a"), Some("1"));
        assert_eq!(doc.attr(root, "b"), Some("two"));
        assert_eq!(elements(&doc, root), ["g", "rect"]);
        let rect = doc.children(root).nth(1).unwrap();
        assert_eq!(doc.attr(rect, "x"), Some("<&AB"));
        assert_eq!(doc.text(root), "hi<raw>");
    }

    #[test]
    fn namespaces() {
        let doc = Document::parse(
            r##"<svg:svg xmlns:svg="http://www.w3.org/2000/svg" xmlns:x="http://www.w3.org/1999/xlink" xmlns:o="urn:other"><svg:use x:href="#a"/><o:rect/></svg:svg>"##,
        )
        .unwrap();
        let root = doc.root_element().unwrap();
        assert_eq!(doc.name(root), "svg");
        assert_eq!(elements(&doc, root), ["use", FOREIGN]);
        let u = doc.children(root).next().unwrap();
        assert_eq!(doc.attr(u, "xlink:href"), Some("#a"));
        let doc = Document::parse(r#"<svg xmlns="urn:other"><rect/></svg>"#).unwrap();
        assert_eq!(doc.name(doc.root_element().unwrap()), FOREIGN);
    }

    #[test]
    fn doctype_entities() {
        let doc = Document::parse(
            "<!DOCTYPE svg [ <!ENTITY c \"green\"> <!ENTITY R \"<rect fill='&c;'/>\"> ]><svg fill=\"&c;\">&R;</svg>",
        )
        .unwrap();
        let root = doc.root_element().unwrap();
        assert_eq!(doc.attr(root, "fill"), Some("green"));
        let r = doc.children(root).next().unwrap();
        assert_eq!(doc.name(r), "rect");
        assert_eq!(doc.attr(r, "fill"), Some("green"));
    }

    #[test]
    fn whitespace_in_attributes_becomes_spaces() {
        let doc = Document::parse("<svg d=\"M0\n0\tL1 1\"/>").unwrap();
        assert_eq!(
            doc.attr(doc.root_element().unwrap(), "d"),
            Some("M0 0 L1 1")
        );
    }

    #[test]
    fn errors_never_panic() {
        for bad in [
            "",
            "<",
            "<svg",
            "<svg a=1/>",
            "<svg></g>",
            "<svg><g></svg>",
            "<svg/><svg/>",
            "<svg a=\"1\" a=\"2\"/>",
            "<svg>&nope;</svg>",
            "<svg>&amp</svg>",
            "<!-- x",
            "<svg><![CDATA[x</svg>",
            "<!DOCTYPE svg [ <!ENTITY a \"&a;\"> ]><svg>&a;</svg>",
            "<svg x=\"é\"></svg >",
        ] {
            let _ = Document::parse(bad);
        }
        assert!(Document::parse("<svg></g>").is_err());
        assert!(Document::parse("<!DOCTYPE svg [ <!ENTITY a \"&a;\"> ]><svg>&a;</svg>").is_err());
        assert!(Document::parse("<svg x=\"é\"></svg >").is_ok());
    }

    #[test]
    fn deep_nesting_is_an_error() {
        let s = "<g>".repeat(MAX_DEPTH + 5);
        assert!(Document::parse(&s).is_err());
    }
}
