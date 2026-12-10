use crate::error::VaultError;
use crate::templates::{atomic_write_file, current_utc_iso_date};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const MAX_HTML_NESTING_DEPTH: usize = 128;

/// Options controlling HTML-to-OFM Web Clipper conversion.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipOptions {
    /// Explicit canonical source URL (overrides `<link rel="canonical">` and `og:url` and resolves relative links/images).
    pub source_url: Option<String>,
    /// Explicit clipped date (`YYYY-MM-DD`); defaults to current UTC ISO date when `None`.
    pub clipped_date: Option<String>,
    /// Optional title override (overrides HTML `<title>` / `og:title` / `<h1>`).
    pub title_override: Option<String>,
    /// Optional author override.
    pub author_override: Option<String>,
    /// Additional Obsidian tags to merge into frontmatter `tags`.
    pub extra_tags: Vec<String>,
}

/// Extracted metadata emitted into the clipped note's YAML frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipFrontmatter {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    pub clipped: String,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Deterministic output returned by `clip_html_to_ofm` / `clip_html_file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipResult {
    pub frontmatter: ClipFrontmatter,
    pub body: String,
    pub markdown: String,
    pub headings_count: usize,
    pub links_count: usize,
    pub images_count: usize,
    pub code_blocks_count: usize,
    pub tables_count: usize,
    pub stripped_dangerous_urls: usize,
    pub stripped_noise_nodes: usize,
}

#[derive(Debug, Clone)]
enum DomNode {
    Element(ElementNode),
    Text(String),
}

#[derive(Debug, Clone)]
struct ElementNode {
    tag: String,
    attrs: BTreeMap<String, String>,
    children: Vec<DomNode>,
}

impl ElementNode {
    fn new(tag: String, attrs: BTreeMap<String, String>) -> Self {
        Self {
            tag,
            attrs,
            children: Vec::new(),
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }

    fn has_class(&self, needle: &str) -> bool {
        self.attr("class").is_some_and(|cls| {
            cls.split_whitespace()
                .any(|c| c.eq_ignore_ascii_case(needle))
        })
    }

    fn text_content(&self) -> String {
        let mut out = String::new();
        collect_plain_text(&self.children, &mut out);
        out
    }
}

fn collect_plain_text(nodes: &[DomNode], out: &mut String) {
    for node in nodes {
        match node {
            DomNode::Text(t) => out.push_str(t),
            DomNode::Element(el) => {
                if !is_always_stripped_tag(&el.tag) {
                    collect_plain_text(&el.children, out);
                }
            }
        }
    }
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_raw_text_element(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "noscript" | "template")
}

fn is_always_stripped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "template"
            | "iframe"
            | "object"
            | "embed"
            | "applet"
            | "nav"
            | "footer"
            | "form"
            | "button"
            | "select"
            | "textarea"
            | "canvas"
            | "svg"
            | "dialog"
            | "menu"
            | "head"
            | "title"
            | "meta"
            | "link"
    )
}

fn is_callout_element(el: &ElementNode) -> bool {
    if el.attr("data-callout").is_some() {
        return true;
    }
    el.attr("class").is_some_and(|cls| {
        cls.split_whitespace().any(|c| {
            let lc = c.to_ascii_lowercase();
            lc == "callout" || lc == "admonition" || lc.starts_with("admonition-")
        })
    })
}

/// Pure-Rust fault-tolerant HTML tokenizer and DOM tree builder (panic-free on arbitrary input).
fn parse_html_dom(html: &str) -> ElementNode {
    let mut stack: Vec<ElementNode> =
        vec![ElementNode::new("document".to_string(), BTreeMap::new())];
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        // Find next '<'
        let next_lt = html.get(i..).and_then(|s| s.find('<')).map(|r| i + r);
        let Some(lt) = next_lt else {
            if let Some(rest) = html.get(i..) {
                if !rest.is_empty() {
                    if let Some(top) = stack.last_mut() {
                        top.children.push(DomNode::Text(decode_html_entities(rest)));
                    }
                }
            }
            break;
        };

        if lt > i {
            if let Some(text) = html.get(i..lt) {
                if !text.is_empty() {
                    if let Some(top) = stack.last_mut() {
                        top.children.push(DomNode::Text(decode_html_entities(text)));
                    }
                }
            }
        }

        // Comment <!-- ... -->
        if html.get(lt..).is_some_and(|s| s.starts_with("<!--")) {
            if let Some(rel) = html.get(lt + 4..).and_then(|s| s.find("-->")) {
                i = lt + 4 + rel + 3;
            } else {
                break;
            }
            continue;
        }

        // CDATA <![CDATA[ ... ]]>
        if html.get(lt..).is_some_and(|s| s.starts_with("<![CDATA[")) {
            if let Some(rel) = html.get(lt + 9..).and_then(|s| s.find("]]>")) {
                if let Some(cdata) = html.get(lt + 9..lt + 9 + rel) {
                    if let Some(top) = stack.last_mut() {
                        top.children.push(DomNode::Text(cdata.to_string()));
                    }
                }
                i = lt + 9 + rel + 3;
            } else {
                break;
            }
            continue;
        }

        // DOCTYPE / declaration / processing instruction <!...> or <?...>
        if matches!(bytes.get(lt + 1).copied(), Some(b'!') | Some(b'?')) {
            if let Some(rel) = html.get(lt + 2..).and_then(|s| s.find('>')) {
                i = lt + 2 + rel + 1;
            } else {
                break;
            }
            continue;
        }

        // Closing tag </tag>
        if bytes.get(lt + 1).copied() == Some(b'/') {
            let tag_end = html
                .get(lt + 2..)
                .and_then(|s| s.find('>'))
                .map(|r| lt + 2 + r);
            let Some(gt) = tag_end else {
                break;
            };
            let raw_name = html
                .get(lt + 2..gt)
                .unwrap_or("")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !raw_name.is_empty() && stack.len() > 1 {
                if let Some(match_idx) = stack
                    .iter()
                    .enumerate()
                    .skip(1)
                    .rev()
                    .find(|(_, el)| el.tag == raw_name)
                    .map(|(idx, _)| idx)
                {
                    while stack.len() > match_idx {
                        if let Some(closed) = stack.pop() {
                            if let Some(parent) = stack.last_mut() {
                                parent.children.push(DomNode::Element(closed));
                            }
                        }
                    }
                }
            }
            i = gt + 1;
            continue;
        }

        // Opening tag <tag attr="val" ...>
        let next_b = bytes.get(lt + 1).copied().unwrap_or(0);
        if !next_b.is_ascii_alphabetic() {
            // Stray '<' treated as literal text
            if let Some(top) = stack.last_mut() {
                top.children.push(DomNode::Text("<".to_string()));
            }
            i = lt + 1;
            continue;
        }

        let Some((tag_name, attrs, self_closing, next_pos)) = parse_opening_tag(html, lt) else {
            if let Some(top) = stack.last_mut() {
                top.children.push(DomNode::Text("<".to_string()));
            }
            i = lt + 1;
            continue;
        };

        // Raw text elements (<script>, <style>, <noscript>, <template>) consume verbatim until </tag>
        if is_raw_text_element(&tag_name) && !self_closing {
            let close_pat = format!("</{tag_name}");
            let mut search = next_pos;
            let mut closed_at = len;
            while search < len {
                let Some(rem) = html.get(search..) else {
                    break;
                };
                if let Some(rel) = find_ascii_case_insensitive(rem, &close_pat) {
                    let after_name = search + rel + close_pat.len();
                    if let Some(gt_rel) = html.get(after_name..).and_then(|s| s.find('>')) {
                        closed_at = after_name + gt_rel + 1;
                        break;
                    }
                    search = after_name;
                } else {
                    break;
                }
            }
            let el = ElementNode::new(tag_name, attrs);
            if let Some(top) = stack.last_mut() {
                top.children.push(DomNode::Element(el));
            }
            i = closed_at;
            continue;
        }

        // Auto-close implicit peers (`<li>` inside `<li>`, `<p>` inside `<p>`, `<td>`/`<th>` inside `<td>`/`<th>`, `<tr>` inside `<tr>`)
        auto_close_implicit_tags(&mut stack, &tag_name);

        let el = ElementNode::new(tag_name.clone(), attrs);
        if self_closing || is_void_element(&tag_name) || stack.len() >= MAX_HTML_NESTING_DEPTH {
            if let Some(top) = stack.last_mut() {
                top.children.push(DomNode::Element(el));
            }
        } else {
            stack.push(el);
        }
        i = next_pos;
    }

    while stack.len() > 1 {
        if let Some(closed) = stack.pop() {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(DomNode::Element(closed));
            }
        }
    }

    stack
        .pop()
        .unwrap_or_else(|| ElementNode::new("document".to_string(), BTreeMap::new()))
}

fn auto_close_implicit_tags(stack: &mut Vec<ElementNode>, incoming: &str) {
    let should_close = match incoming {
        "li" => stack.last().is_some_and(|el| el.tag == "li"),
        "p" => stack.last().is_some_and(|el| el.tag == "p"),
        "dt" | "dd" => stack
            .last()
            .is_some_and(|el| el.tag == "dt" || el.tag == "dd"),
        "td" | "th" => stack
            .last()
            .is_some_and(|el| el.tag == "td" || el.tag == "th"),
        "tr" => stack
            .last()
            .is_some_and(|el| matches!(el.tag.as_str(), "tr" | "td" | "th")),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "table" | "blockquote" | "pre"
        | "hr" => stack.last().is_some_and(|el| el.tag == "p"),
        _ => false,
    };
    if should_close && stack.len() > 1 {
        if let Some(closed) = stack.pop() {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(DomNode::Element(closed));
            }
        }
        if incoming == "tr" && stack.len() > 1 && stack.last().is_some_and(|el| el.tag == "tr") {
            if let Some(closed) = stack.pop() {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(DomNode::Element(closed));
                }
            }
        }
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    for pos in 0..=(hb.len() - nb.len()) {
        if let Some(slice) = hb.get(pos..pos + nb.len()) {
            if slice
                .iter()
                .zip(nb.iter())
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
            {
                return Some(pos);
            }
        }
    }
    None
}

fn parse_opening_tag(
    html: &str,
    lt: usize,
) -> Option<(String, BTreeMap<String, String>, bool, usize)> {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = lt + 1;

    let name_start = i;
    while i < len {
        let b = bytes.get(i).copied().unwrap_or(0);
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':' {
            i += 1;
        } else {
            break;
        }
    }
    if i == name_start {
        return None;
    }
    let tag_name = html.get(name_start..i)?.to_ascii_lowercase();
    let mut attrs: BTreeMap<String, String> = BTreeMap::new();
    let mut self_closing = false;

    while i < len {
        // Skip whitespace
        while i < len && bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }
        if i >= len {
            return Some((tag_name, attrs, self_closing, len));
        }
        let b = bytes.get(i).copied().unwrap_or(0);
        if b == b'>' {
            return Some((tag_name, attrs, self_closing, i + 1));
        }
        if b == b'/' {
            if bytes.get(i + 1).copied() == Some(b'>') {
                self_closing = true;
                return Some((tag_name, attrs, self_closing, i + 2));
            }
            i += 1;
            continue;
        }

        // Attribute name
        let attr_start = i;
        while i < len {
            let ab = bytes.get(i).copied().unwrap_or(0);
            if ab.is_ascii_whitespace() || matches!(ab, b'=' | b'>' | b'/') {
                break;
            }
            i += 1;
        }
        if i == attr_start {
            i += 1;
            continue;
        }
        let attr_name = html.get(attr_start..i).unwrap_or("").to_ascii_lowercase();

        while i < len && bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
            i += 1;
        }

        let attr_val = if bytes.get(i).copied() == Some(b'=') {
            i += 1;
            while i < len && bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
                i += 1;
            }
            let quote = bytes.get(i).copied().unwrap_or(0);
            if quote == b'"' || quote == b'\'' {
                i += 1;
                let val_start = i;
                while i < len && bytes.get(i).copied() != Some(quote) {
                    i += 1;
                }
                let raw = html.get(val_start..i).unwrap_or("");
                if i < len {
                    i += 1;
                }
                decode_html_entities(raw)
            } else {
                let val_start = i;
                while i < len {
                    let vb = bytes.get(i).copied().unwrap_or(0);
                    if vb.is_ascii_whitespace() || vb == b'>' {
                        break;
                    }
                    i += 1;
                }
                let raw = html.get(val_start..i).unwrap_or("");
                decode_html_entities(raw)
            }
        } else {
            String::new()
        };

        if !attr_name.is_empty() {
            attrs.insert(attr_name, attr_val);
        }
    }

    Some((tag_name, attrs, self_closing, len))
}

/// Decode common named, decimal (`&#123;`), and hexadecimal (`&#x1F600;`) HTML character entities.
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        if bytes.get(i).copied() == Some(b'&') {
            if let Some(semi_rel) = input
                .get(i + 1..)
                .and_then(|s| s.find(';'))
                .filter(|&r| r > 0 && r <= 16)
            {
                let entity = input.get(i + 1..i + 1 + semi_rel).unwrap_or("");
                if let Some(decoded) = decode_single_entity(entity) {
                    out.push_str(&decoded);
                    i += 1 + semi_rel + 1;
                    continue;
                }
            }
        }
        if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(num) = entity.strip_prefix('#') {
        let cp = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        if cp == 0 {
            return None;
        }
        let ch = char::from_u32(cp)?;
        return Some(ch.to_string());
    }
    let s = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "hellip" => "\u{2026}",
        "copy" => "\u{00a9}",
        "reg" => "\u{00ae}",
        "trade" => "\u{2122}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201c}",
        "rdquo" => "\u{201d}",
        "laquo" => "\u{00ab}",
        "raquo" => "\u{00bb}",
        "bull" => "\u{2022}",
        "times" => "\u{00d7}",
        "divide" => "\u{00f7}",
        "euro" => "\u{20ac}",
        "pound" => "\u{00a3}",
        "yen" => "\u{00a5}",
        "rarr" => "\u{2192}",
        "larr" => "\u{2190}",
        "uarr" => "\u{2191}",
        "darr" => "\u{2193}",
        "harr" => "\u{2194}",
        _ => return None,
    };
    Some(s.to_string())
}

#[derive(Default)]
struct ExtractedMetadata {
    og_title: Option<String>,
    twitter_title: Option<String>,
    html_title: Option<String>,
    first_h1: Option<String>,
    canonical_url: Option<String>,
    og_url: Option<String>,
    author: Option<String>,
    published: Option<String>,
    description: Option<String>,
    tags: BTreeSet<String>,
}

fn extract_metadata(node: &ElementNode, meta: &mut ExtractedMetadata) {
    match node.tag.as_str() {
        "title" => {
            if meta.html_title.is_none() {
                let t = collapse_ws(&node.text_content());
                if !t.is_empty() {
                    meta.html_title = Some(t);
                }
            }
        }
        "h1" => {
            if meta.first_h1.is_none() {
                let t = collapse_ws(&node.text_content());
                if !t.is_empty() {
                    meta.first_h1 = Some(t);
                }
            }
        }
        "meta" => {
            let content = node.attr("content").map(collapse_ws).unwrap_or_default();
            if !content.is_empty() {
                let prop = node
                    .attr("property")
                    .or_else(|| node.attr("name"))
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match prop.as_str() {
                    "og:title" => meta.og_title = Some(content),
                    "twitter:title" => meta.twitter_title = Some(content),
                    "og:url" => meta.og_url = Some(content),
                    "author" | "article:author" | "og:article:author" | "twitter:creator" => {
                        if meta.author.is_none() {
                            meta.author = Some(content);
                        }
                    }
                    "article:published_time"
                    | "date"
                    | "pubdate"
                    | "publish_date"
                    | "dc.date"
                    | "dc.date.issued" => {
                        if meta.published.is_none() {
                            meta.published = Some(normalize_published_date(&content));
                        }
                    }
                    "description" | "og:description" | "twitter:description" => {
                        if meta.description.is_none() {
                            meta.description = Some(content);
                        }
                    }
                    "keywords" => {
                        for raw_tag in content.split(',') {
                            if let Some(clean) = sanitize_tag(raw_tag) {
                                meta.tags.insert(clean);
                            }
                        }
                    }
                    "article:tag" => {
                        if let Some(clean) = sanitize_tag(&content) {
                            meta.tags.insert(clean);
                        }
                    }
                    _ => {}
                }
            }
        }
        "link" => {
            if node.attr("rel").is_some_and(|r| {
                r.split_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("canonical"))
            }) {
                if let Some(href) = node.attr("href") {
                    let trimmed = href.trim();
                    if !trimmed.is_empty() {
                        meta.canonical_url = Some(trimmed.to_string());
                    }
                }
            }
        }
        "a" => {
            if meta.author.is_none()
                && node.attr("rel").is_some_and(|r| {
                    r.split_whitespace()
                        .any(|w| w.eq_ignore_ascii_case("author"))
                })
            {
                let t = collapse_ws(&node.text_content());
                if !t.is_empty() {
                    meta.author = Some(t);
                }
            }
        }
        "time" if meta.published.is_none() => {
            if let Some(dt) = node.attr("datetime") {
                let trimmed = dt.trim();
                if !trimmed.is_empty() {
                    meta.published = Some(normalize_published_date(trimmed));
                }
            }
        }
        _ => {}
    }

    for child in &node.children {
        if let DomNode::Element(el) = child {
            extract_metadata(el, meta);
        }
    }
}

fn normalize_published_date(raw: &str) -> String {
    let trimmed = raw.trim();
    // If ISO timestamp like 2026-04-12T10:30:00Z, preserve clean YYYY-MM-DD prefix if valid.
    if trimmed.len() >= 10 {
        if let Some(prefix) = trimmed.get(..10) {
            let b = prefix.as_bytes();
            if b.get(4) == Some(&b'-')
                && b.get(7) == Some(&b'-')
                && b.iter()
                    .enumerate()
                    .all(|(idx, ch)| idx == 4 || idx == 7 || ch.is_ascii_digit())
            {
                return prefix.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn sanitize_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#');
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '/' {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_dash = false;
        } else if (ch.is_whitespace() || ch == '-') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let clean = out.trim_matches(['-', '/']).to_string();
    if clean.is_empty() || clean.chars().all(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(clean)
    }
}

fn find_first_element_by_tag<'a>(node: &'a ElementNode, tag: &str) -> Option<&'a ElementNode> {
    if node.tag == tag {
        return Some(node);
    }
    for child in &node.children {
        if let DomNode::Element(el) = child {
            if let Some(found) = find_first_element_by_tag(el, tag) {
                return Some(found);
            }
        }
    }
    None
}

fn select_content_root(doc: &ElementNode) -> &ElementNode {
    if let Some(article) = find_first_element_by_tag(doc, "article") {
        if !collapse_ws(&article.text_content()).is_empty() {
            return article;
        }
    }
    if let Some(main_el) = find_first_element_by_tag(doc, "main") {
        if !collapse_ws(&main_el.text_content()).is_empty() {
            return main_el;
        }
    }
    if let Some(body) = find_first_element_by_tag(doc, "body") {
        return body;
    }
    doc
}

struct RenderContext<'a> {
    base_url: Option<&'a str>,
    headings_count: usize,
    links_count: usize,
    images_count: usize,
    code_blocks_count: usize,
    tables_count: usize,
    stripped_dangerous_urls: usize,
    stripped_noise_nodes: usize,
}

impl<'a> RenderContext<'a> {
    fn new(base_url: Option<&'a str>) -> Self {
        Self {
            base_url,
            headings_count: 0,
            links_count: 0,
            images_count: 0,
            code_blocks_count: 0,
            tables_count: 0,
            stripped_dangerous_urls: 0,
            stripped_noise_nodes: 0,
        }
    }

    fn sanitize_link_url(&mut self, raw: &str) -> Option<String> {
        let cleaned = strip_control_chars(raw).trim().to_string();
        if cleaned.is_empty() {
            return None;
        }
        let lower_no_ws: String = cleaned
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        if lower_no_ws.starts_with("javascript:")
            || lower_no_ws.starts_with("vbscript:")
            || lower_no_ws.starts_with("data:")
            || lower_no_ws.starts_with("file:")
        {
            self.stripped_dangerous_urls += 1;
            return None;
        }
        Some(resolve_relative_url(&cleaned, self.base_url))
    }

    fn sanitize_image_url(&mut self, raw: &str) -> Option<String> {
        let cleaned = strip_control_chars(raw).trim().to_string();
        if cleaned.is_empty() {
            return None;
        }
        let lower_no_ws: String = cleaned
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        if lower_no_ws.starts_with("javascript:")
            || lower_no_ws.starts_with("vbscript:")
            || lower_no_ws.starts_with("file:")
            || (lower_no_ws.starts_with("data:")
                && !(lower_no_ws.starts_with("data:image/png;")
                    || lower_no_ws.starts_with("data:image/jpeg;")
                    || lower_no_ws.starts_with("data:image/jpg;")
                    || lower_no_ws.starts_with("data:image/gif;")
                    || lower_no_ws.starts_with("data:image/webp;")))
        {
            self.stripped_dangerous_urls += 1;
            return None;
        }
        Some(resolve_relative_url(&cleaned, self.base_url))
    }
}

fn strip_control_chars(s: &str) -> String {
    s.chars().filter(|&c| !c.is_control()).collect()
}

fn resolve_relative_url(href: &str, base_url: Option<&str>) -> String {
    if href.starts_with("http://")
        || href.starts_with("https://")
        || href.starts_with("mailto:")
        || href.starts_with("data:")
        || href.starts_with('#')
    {
        return href.to_string();
    }
    let Some(base) = base_url else {
        return href.to_string();
    };
    if href.starts_with("//") {
        let scheme = base.split_once("://").map(|(s, _)| s).unwrap_or("https");
        return format!("{scheme}:{href}");
    }
    let Some((scheme, rest)) = base.split_once("://") else {
        return href.to_string();
    };
    let origin_end = rest.find('/').unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", rest.get(..origin_end).unwrap_or(rest));
    if href.starts_with('/') {
        return format!("{origin}{href}");
    }
    let base_path = rest.get(origin_end..).unwrap_or("/");
    let base_dir = match base_path.rfind('/') {
        Some(idx) => base_path.get(..=idx).unwrap_or("/"),
        None => "/",
    };
    let combined = format!("{base_dir}{href}");
    let normalized = normalize_url_path(&combined);
    format!("{origin}{normalized}")
}

fn normalize_url_path(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            other => segs.push(other),
        }
    }
    format!("/{}", segs.join("/"))
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "article"
            | "aside"
            | "blockquote"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "ul"
    )
}

fn render_blocks(nodes: &[DomNode], ctx: &mut RenderContext<'_>, in_article: bool) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut inline_buf: Vec<&DomNode> = Vec::new();

    let flush_inline =
        |buf: &mut Vec<&DomNode>, blocks: &mut Vec<String>, ctx: &mut RenderContext<'_>| {
            if buf.is_empty() {
                return;
            }
            let rendered = render_inline_refs(buf, ctx);
            let trimmed = rendered.trim();
            if !trimmed.is_empty() {
                blocks.push(trimmed.to_string());
            }
            buf.clear();
        };

    for node in nodes {
        match node {
            DomNode::Text(_) => inline_buf.push(node),
            DomNode::Element(el) => {
                if is_always_stripped_tag(&el.tag) {
                    ctx.stripped_noise_nodes += 1;
                    continue;
                }
                if el.tag == "aside" && !is_callout_element(el) {
                    ctx.stripped_noise_nodes += 1;
                    continue;
                }
                if el.tag == "header" && !in_article {
                    // Page-level chrome header outside <article>: skip unless it has an h1
                    if find_first_element_by_tag(el, "h1").is_none() {
                        ctx.stripped_noise_nodes += 1;
                        continue;
                    }
                }
                if is_block_tag(&el.tag) {
                    flush_inline(&mut inline_buf, &mut blocks, ctx);
                    let block_md = render_block_element(el, ctx, in_article || el.tag == "article");
                    let trimmed = block_md.trim();
                    if !trimmed.is_empty() {
                        blocks.push(trimmed.to_string());
                    }
                } else {
                    inline_buf.push(node);
                }
            }
        }
    }
    flush_inline(&mut inline_buf, &mut blocks, ctx);
    blocks.join("\n\n")
}

fn render_block_element(el: &ElementNode, ctx: &mut RenderContext<'_>, in_article: bool) -> String {
    match el.tag.as_str() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = el
                .tag
                .as_bytes()
                .get(1)
                .and_then(|&b| (b.is_ascii_digit()).then_some((b - b'0') as usize))
                .unwrap_or(1)
                .clamp(1, 6);
            let text = render_inline_nodes(&el.children, ctx);
            let clean = collapse_ws(&text);
            if clean.is_empty() {
                String::new()
            } else {
                ctx.headings_count += 1;
                format!("{} {}", "#".repeat(level), clean)
            }
        }
        "p" => {
            let text = render_inline_nodes(&el.children, ctx);
            text.trim().to_string()
        }
        "hr" => "---".to_string(),
        "pre" => render_code_block(el, ctx),
        "blockquote" => render_blockquote_or_callout(el, ctx, in_article),
        "ul" => render_list(el, false, 0, ctx),
        "ol" => render_list(el, true, 0, ctx),
        "table" => render_table(el, ctx),
        "figure" => render_figure(el, ctx),
        "dl" => render_definition_list(el, ctx),
        "div" | "aside" | "section" if is_callout_element(el) => {
            render_callout_container(el, ctx, in_article)
        }
        _ => render_blocks(&el.children, ctx, in_article),
    }
}

fn detect_code_language(el: &ElementNode) -> String {
    let mut candidates: Vec<&str> = Vec::new();
    for attr_key in ["data-lang", "data-language", "lang", "class"] {
        if let Some(val) = el.attr(attr_key) {
            candidates.push(val);
        }
    }
    // Also inspect inner <code> element if present.
    for child in &el.children {
        if let DomNode::Element(cel) = child {
            if cel.tag == "code" {
                for attr_key in ["data-lang", "data-language", "lang", "class"] {
                    if let Some(val) = cel.attr(attr_key) {
                        candidates.push(val);
                    }
                }
            }
        }
    }

    for raw in candidates {
        for token in raw.split(|c: char| c.is_whitespace() || c == ';') {
            let tok = token.trim();
            if tok.is_empty() {
                continue;
            }
            let lc = tok.to_ascii_lowercase();
            for prefix in [
                "language-",
                "lang-",
                "highlight-source-",
                "source-",
                "prism-",
                "brush:",
            ] {
                if let Some(rest) = lc.strip_prefix(prefix) {
                    let clean: String = rest
                        .chars()
                        .take_while(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_')
                        })
                        .collect();
                    if !clean.is_empty() {
                        return clean;
                    }
                }
            }
        }
        // Direct data-lang / data-language single token
        let trimmed = raw.trim().to_ascii_lowercase();
        if !trimmed.is_empty()
            && !trimmed.contains(' ')
            && !trimmed.starts_with("hljs")
            && !trimmed.starts_with("highlight")
            && !trimmed.starts_with("code")
            && !trimmed.starts_with("sourcecode")
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '#' | '-' | '_'))
        {
            return trimmed;
        }
    }
    String::new()
}

fn collect_pre_text(nodes: &[DomNode], out: &mut String) {
    for node in nodes {
        match node {
            DomNode::Text(t) => out.push_str(t),
            DomNode::Element(el) => {
                if el.tag == "br" {
                    out.push('\n');
                } else if !is_always_stripped_tag(&el.tag) {
                    collect_pre_text(&el.children, out);
                }
            }
        }
    }
}

fn render_code_block(el: &ElementNode, ctx: &mut RenderContext<'_>) -> String {
    let lang = detect_code_language(el);
    let mut code = String::new();
    collect_pre_text(&el.children, &mut code);
    let code = code.replace("\r\n", "\n").trim_matches('\n').to_string();

    // Choose fence length strictly longer than any run of backticks inside the code.
    let mut max_ticks = 0usize;
    let mut cur_ticks = 0usize;
    for ch in code.chars() {
        if ch == '`' {
            cur_ticks += 1;
            if cur_ticks > max_ticks {
                max_ticks = cur_ticks;
            }
        } else {
            cur_ticks = 0;
        }
    }
    let fence = "`".repeat(max_ticks.saturating_add(1).max(3));
    ctx.code_blocks_count += 1;
    format!("{fence}{lang}\n{code}\n{fence}")
}

fn detect_callout_type_and_fold(el: &ElementNode) -> (String, Option<char>) {
    let mut callout_type = el
        .attr("data-callout")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut fold: Option<char> = None;
    if let Some(df) = el.attr("data-callout-fold") {
        if df == "-" {
            fold = Some('-');
        } else if df == "+" {
            fold = Some('+');
        }
    }

    if let Some(cls) = el.attr("class") {
        for token in cls.split_whitespace() {
            let lc = token.to_ascii_lowercase();
            if lc == "is-collapsed" || lc == "collapsed" {
                fold = Some('-');
            }
            if callout_type.is_none() {
                let candidate = lc
                    .strip_prefix("callout-")
                    .or_else(|| lc.strip_prefix("admonition-"))
                    .unwrap_or(lc.as_str());
                if matches!(
                    candidate,
                    "note"
                        | "tip"
                        | "hint"
                        | "warning"
                        | "caution"
                        | "danger"
                        | "error"
                        | "important"
                        | "info"
                        | "example"
                        | "quote"
                        | "bug"
                        | "todo"
                        | "abstract"
                        | "summary"
                        | "success"
                        | "question"
                        | "failure"
                ) {
                    callout_type = Some(candidate.to_string());
                }
            }
        }
    }

    (callout_type.unwrap_or_else(|| "note".to_string()), fold)
}

fn render_callout_container(
    el: &ElementNode,
    ctx: &mut RenderContext<'_>,
    in_article: bool,
) -> String {
    let (ctype, fold) = detect_callout_type_and_fold(el);
    let mut title: Option<String> = el
        .attr("data-callout-title")
        .map(collapse_ws)
        .filter(|s| !s.is_empty());

    let mut body_nodes: Vec<DomNode> = Vec::new();
    for child in &el.children {
        if let DomNode::Element(cel) = child {
            let is_title = cel.has_class("callout-title")
                || cel.has_class("admonition-title")
                || cel.has_class("callout-title-inner");
            if is_title && title.is_none() {
                let t = collapse_ws(&cel.text_content());
                if !t.is_empty() {
                    title = Some(t);
                }
                continue;
            }
        }
        body_nodes.push(child.clone());
    }

    let fold_suffix = fold.map(|c| c.to_string()).unwrap_or_default();
    let header = match title {
        Some(t) => format!("> [!{ctype}]{fold_suffix} {t}"),
        None => format!("> [!{ctype}]{fold_suffix}"),
    };
    let inner = render_blocks(&body_nodes, ctx, in_article);
    if inner.trim().is_empty() {
        header
    } else {
        let mut lines = vec![header];
        for line in inner.lines() {
            if line.is_empty() {
                lines.push(">".to_string());
            } else {
                lines.push(format!("> {line}"));
            }
        }
        lines.join("\n")
    }
}

fn render_blockquote_or_callout(
    el: &ElementNode,
    ctx: &mut RenderContext<'_>,
    in_article: bool,
) -> String {
    if is_callout_element(el) {
        return render_callout_container(el, ctx, in_article);
    }
    let inner = render_blocks(&el.children, ctx, in_article);
    if inner.trim().is_empty() {
        return String::new();
    }
    inner
        .lines()
        .map(|line| {
            if line.is_empty() {
                ">".to_string()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_list(
    el: &ElementNode,
    ordered: bool,
    depth: usize,
    ctx: &mut RenderContext<'_>,
) -> String {
    let indent = "  ".repeat(depth);
    let mut counter: usize = el
        .attr("start")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1);
    let mut lines: Vec<String> = Vec::new();

    for child in &el.children {
        let DomNode::Element(li) = child else {
            continue;
        };
        if li.tag != "li" {
            continue;
        }
        let mut inline_nodes: Vec<&DomNode> = Vec::new();
        let mut nested_blocks: Vec<String> = Vec::new();
        let mut checkbox: Option<bool> = None;

        for li_child in &li.children {
            match li_child {
                DomNode::Element(sub) if sub.tag == "ul" => {
                    let sub_md = render_list(sub, false, depth + 1, ctx);
                    if !sub_md.is_empty() {
                        nested_blocks.push(sub_md);
                    }
                }
                DomNode::Element(sub) if sub.tag == "ol" => {
                    let sub_md = render_list(sub, true, depth + 1, ctx);
                    if !sub_md.is_empty() {
                        nested_blocks.push(sub_md);
                    }
                }
                DomNode::Element(sub)
                    if sub.tag == "input"
                        && sub
                            .attr("type")
                            .is_some_and(|t| t.eq_ignore_ascii_case("checkbox")) =>
                {
                    if checkbox.is_none() {
                        checkbox = Some(sub.attrs.contains_key("checked"));
                    }
                }
                DomNode::Element(sub) if sub.tag == "p" => {
                    // Check if paragraph begins with a checkbox input
                    for p_child in &sub.children {
                        if let DomNode::Element(inp) = p_child {
                            if inp.tag == "input"
                                && inp
                                    .attr("type")
                                    .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
                                && checkbox.is_none()
                            {
                                checkbox = Some(inp.attrs.contains_key("checked"));
                                continue;
                            }
                        }
                        inline_nodes.push(p_child);
                    }
                }
                DomNode::Element(sub) if sub.tag == "pre" => {
                    let code = render_code_block(sub, ctx);
                    if !code.is_empty() {
                        let indented = code
                            .lines()
                            .map(|l| format!("{indent}  {l}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        nested_blocks.push(indented);
                    }
                }
                other => inline_nodes.push(other),
            }
        }

        let text = collapse_ws(&render_inline_refs(&inline_nodes, ctx));
        let marker = if let Some(checked) = checkbox {
            if checked {
                "- [x] ".to_string()
            } else {
                "- [ ] ".to_string()
            }
        } else if ordered {
            let m = format!("{counter}. ");
            counter += 1;
            m
        } else {
            "- ".to_string()
        };

        if !text.is_empty() || !nested_blocks.is_empty() {
            lines.push(format!("{indent}{marker}{text}").trim_end().to_string());
            for nb in nested_blocks {
                lines.push(nb);
            }
        }
    }

    lines.join("\n")
}

#[derive(Clone, Copy)]
enum ColAlign {
    None,
    Left,
    Center,
    Right,
}

fn detect_cell_align(cell: &ElementNode) -> ColAlign {
    if let Some(a) = cell.attr("align") {
        match a.trim().to_ascii_lowercase().as_str() {
            "left" => return ColAlign::Left,
            "center" => return ColAlign::Center,
            "right" => return ColAlign::Right,
            _ => {}
        }
    }
    if let Some(style) = cell.attr("style") {
        let lower = style.to_ascii_lowercase();
        if let Some(pos) = lower.find("text-align") {
            let after = lower.get(pos + 10..).unwrap_or("");
            if let Some((_, val)) = after.split_once(':') {
                let first = val.split(';').next().unwrap_or("").trim();
                match first {
                    "left" => return ColAlign::Left,
                    "center" => return ColAlign::Center,
                    "right" => return ColAlign::Right,
                    _ => {}
                }
            }
        }
    }
    ColAlign::None
}

fn collect_table_rows<'a>(el: &'a ElementNode, out: &mut Vec<&'a ElementNode>) {
    for child in &el.children {
        if let DomNode::Element(cel) = child {
            match cel.tag.as_str() {
                "tr" => out.push(cel),
                "thead" | "tbody" | "tfoot" => collect_table_rows(cel, out),
                _ => {}
            }
        }
    }
}

fn render_table(el: &ElementNode, ctx: &mut RenderContext<'_>) -> String {
    let mut tr_nodes: Vec<&ElementNode> = Vec::new();
    collect_table_rows(el, &mut tr_nodes);
    if tr_nodes.is_empty() {
        return String::new();
    }

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut aligns: Vec<ColAlign> = Vec::new();
    let mut max_cols = 0usize;

    for (row_idx, tr) in tr_nodes.iter().enumerate() {
        let mut cells: Vec<String> = Vec::new();
        for child in &tr.children {
            if let DomNode::Element(cell) = child {
                if cell.tag == "th" || cell.tag == "td" {
                    let raw = render_inline_nodes(&cell.children, ctx);
                    let clean = collapse_ws(&raw).replace('|', "\\|");
                    if row_idx == 0 {
                        aligns.push(detect_cell_align(cell));
                    }
                    cells.push(clean);
                }
            }
        }
        if !cells.is_empty() {
            if cells.len() > max_cols {
                max_cols = cells.len();
            }
            rows.push(cells);
        }
    }

    if rows.is_empty() || max_cols == 0 {
        return String::new();
    }

    while aligns.len() < max_cols {
        aligns.push(ColAlign::None);
    }

    let format_row = |cells: &[String]| -> String {
        let mut padded = Vec::with_capacity(max_cols);
        for col in 0..max_cols {
            padded.push(cells.get(col).cloned().unwrap_or_default());
        }
        format!("| {} |", padded.join(" | "))
    };

    let sep_cells: Vec<&str> = aligns
        .iter()
        .take(max_cols)
        .map(|a| match a {
            ColAlign::None => "---",
            ColAlign::Left => ":---",
            ColAlign::Center => ":---:",
            ColAlign::Right => "---:",
        })
        .collect();

    let mut out = Vec::with_capacity(rows.len() + 1);
    if let Some(header) = rows.first() {
        out.push(format_row(header));
        out.push(format!("| {} |", sep_cells.join(" | ")));
        for row in rows.iter().skip(1) {
            out.push(format_row(row));
        }
    }
    ctx.tables_count += 1;
    out.join("\n")
}

fn render_figure(el: &ElementNode, ctx: &mut RenderContext<'_>) -> String {
    let mut parts = Vec::new();
    for child in &el.children {
        match child {
            DomNode::Element(cel) if cel.tag == "figcaption" => {
                let cap = collapse_ws(&render_inline_nodes(&cel.children, ctx));
                if !cap.is_empty() {
                    parts.push(format!("*{cap}*"));
                }
            }
            DomNode::Element(cel) if cel.tag == "img" => {
                let img = render_inline_element(cel, ctx);
                if !img.is_empty() {
                    parts.push(img);
                }
            }
            DomNode::Element(cel) => {
                let sub = render_block_element(cel, ctx, true);
                if !sub.trim().is_empty() {
                    parts.push(sub.trim().to_string());
                }
            }
            DomNode::Text(_) => {}
        }
    }
    parts.join("\n")
}

fn render_definition_list(el: &ElementNode, ctx: &mut RenderContext<'_>) -> String {
    let mut lines = Vec::new();
    for child in &el.children {
        if let DomNode::Element(cel) = child {
            match cel.tag.as_str() {
                "dt" => {
                    let t = collapse_ws(&render_inline_nodes(&cel.children, ctx));
                    if !t.is_empty() {
                        lines.push(format!("**{t}**"));
                    }
                }
                "dd" => {
                    let d = collapse_ws(&render_inline_nodes(&cel.children, ctx));
                    if !d.is_empty() {
                        lines.push(format!(": {d}"));
                    }
                }
                _ => {}
            }
        }
    }
    lines.join("\n")
}

fn render_inline_nodes(nodes: &[DomNode], ctx: &mut RenderContext<'_>) -> String {
    let refs: Vec<&DomNode> = nodes.iter().collect();
    render_inline_refs(&refs, ctx)
}

fn render_inline_refs(nodes: &[&DomNode], ctx: &mut RenderContext<'_>) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            DomNode::Text(t) => {
                let normalized = normalize_inline_text(t);
                if normalized.starts_with(' ') && (out.is_empty() || out.ends_with([' ', '\n'])) {
                    out.push_str(normalized.trim_start_matches(' '));
                } else {
                    out.push_str(&normalized);
                }
            }
            DomNode::Element(el) => {
                if is_always_stripped_tag(&el.tag) {
                    ctx.stripped_noise_nodes += 1;
                    continue;
                }
                out.push_str(&render_inline_element(el, ctx));
            }
        }
    }
    out
}

fn normalize_inline_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_ws = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn render_inline_element(el: &ElementNode, ctx: &mut RenderContext<'_>) -> String {
    match el.tag.as_str() {
        "br" => "  \n".to_string(),
        "strong" | "b" => wrap_inline(&render_inline_nodes(&el.children, ctx), "**"),
        "em" | "i" => wrap_inline(&render_inline_nodes(&el.children, ctx), "*"),
        "del" | "s" | "strike" => wrap_inline(&render_inline_nodes(&el.children, ctx), "~~"),
        "mark" => wrap_inline(&render_inline_nodes(&el.children, ctx), "=="),
        "code" => {
            let mut raw = String::new();
            collect_pre_text(&el.children, &mut raw);
            let clean = raw.replace('\n', " ");
            if clean.is_empty() {
                String::new()
            } else if clean.contains('`') {
                format!("`` {clean} ``")
            } else {
                format!("`{clean}`")
            }
        }
        "a" => {
            let label = collapse_ws(&render_inline_nodes(&el.children, ctx));
            let href = el.attr("href").unwrap_or("");
            match ctx.sanitize_link_url(href) {
                Some(safe_url) => {
                    ctx.links_count += 1;
                    let text = if label.is_empty() {
                        safe_url.clone()
                    } else {
                        label
                    };
                    format!("[{text}]({safe_url})")
                }
                None => label,
            }
        }
        "img" => {
            let src = el.attr("src").or_else(|| el.attr("data-src")).unwrap_or("");
            match ctx.sanitize_image_url(src) {
                Some(safe_src) => {
                    ctx.images_count += 1;
                    let alt = collapse_ws(el.attr("alt").unwrap_or("")).replace(['[', ']'], "");
                    format!("![{alt}]({safe_src})")
                }
                None => String::new(),
            }
        }
        "q" => {
            let inner = collapse_ws(&render_inline_nodes(&el.children, ctx));
            if inner.is_empty() {
                String::new()
            } else {
                format!("\"{inner}\"")
            }
        }
        _ => render_inline_nodes(&el.children, ctx),
    }
}

fn wrap_inline(inner: &str, marker: &str) -> String {
    let leading_ws = inner.starts_with(' ');
    let trailing_ws = inner.ends_with(' ');
    let core = inner.trim();
    if core.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    if leading_ws {
        out.push(' ');
    }
    out.push_str(marker);
    out.push_str(core);
    out.push_str(marker);
    if trailing_ws {
        out.push(' ');
    }
    out
}

fn yaml_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
        .replace('\r', "");
    format!("\"{escaped}\"")
}

fn render_frontmatter_yaml(fm: &ClipFrontmatter) -> String {
    let mut lines = vec!["---".to_string()];
    lines.push(format!("title: {}", yaml_quote(&fm.title)));
    if let Some(src) = &fm.source {
        lines.push(format!("source: {}", yaml_quote(src)));
    }
    if let Some(author) = &fm.author {
        lines.push(format!("author: {}", yaml_quote(author)));
    }
    if let Some(published) = &fm.published {
        lines.push(format!("published: {}", yaml_quote(published)));
    }
    lines.push(format!("clipped: {}", yaml_quote(&fm.clipped)));
    if !fm.tags.is_empty() {
        lines.push("tags:".to_string());
        for tag in &fm.tags {
            lines.push(format!("  - {tag}"));
        }
    }
    if let Some(desc) = &fm.description {
        lines.push(format!("description: {}", yaml_quote(desc)));
    }
    lines.push("---".to_string());
    lines.join("\n")
}

/// Convert raw HTML into clean Obsidian-Flavored Markdown (OFM) with YAML frontmatter,
/// noise/XSS stripping, nested lists, GFM tables, fenced code blocks with language detection,
/// blockquotes/callouts, links, and sanitized image embeds.
pub fn clip_html_to_ofm(html: &str, options: &ClipOptions) -> ClipResult {
    let dom = parse_html_dom(html);
    let mut meta = ExtractedMetadata::default();
    extract_metadata(&dom, &mut meta);

    let title = options
        .title_override
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or(meta.og_title)
        .or(meta.twitter_title)
        .or(meta.html_title)
        .or(meta.first_h1)
        .unwrap_or_else(|| "Untitled Clip".to_string());

    let raw_source = options
        .source_url
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or(meta.canonical_url)
        .or(meta.og_url);

    let mut ctx = RenderContext::new(None);
    let sanitized_source = raw_source.as_deref().and_then(|u| ctx.sanitize_link_url(u));
    ctx.base_url = sanitized_source.as_deref();

    let author = options
        .author_override
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or(meta.author);

    let clipped = options
        .clipped_date
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(current_utc_iso_date);

    for extra in &options.extra_tags {
        if let Some(clean) = sanitize_tag(extra) {
            meta.tags.insert(clean);
        }
    }

    let root = select_content_root(&dom);
    let in_article = root.tag == "article" || root.tag == "main";
    let body = render_blocks(&root.children, &mut ctx, in_article)
        .trim()
        .to_string();
    let headings_count = ctx.headings_count;
    let links_count = ctx.links_count;
    let images_count = ctx.images_count;
    let code_blocks_count = ctx.code_blocks_count;
    let tables_count = ctx.tables_count;
    let stripped_dangerous_urls = ctx.stripped_dangerous_urls;
    let stripped_noise_nodes = ctx.stripped_noise_nodes;

    let frontmatter = ClipFrontmatter {
        title,
        source: sanitized_source,
        author,
        published: meta.published,
        clipped,
        tags: meta.tags.into_iter().collect(),
        description: meta.description,
    };

    let fm_yaml = render_frontmatter_yaml(&frontmatter);
    let markdown = if body.is_empty() {
        format!("{fm_yaml}\n")
    } else {
        format!("{fm_yaml}\n\n{body}\n")
    };

    ClipResult {
        frontmatter,
        body,
        markdown,
        headings_count,
        links_count,
        images_count,
        code_blocks_count,
        tables_count,
        stripped_dangerous_urls,
        stripped_noise_nodes,
    }
}

/// Read an HTML file from disk, convert it to clean OFM, and optionally write to `output_path`.
pub fn clip_html_file(
    input_path: &Path,
    output_path: Option<&Path>,
    options: &ClipOptions,
) -> Result<ClipResult, VaultError> {
    let html = fs::read_to_string(input_path).map_err(|source| VaultError::Io {
        path: input_path.to_path_buf(),
        source,
    })?;
    let result = clip_html_to_ofm(&html, options);
    if let Some(out) = output_path {
        atomic_write_file(out, result.markdown.as_bytes())?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn converts_full_article_to_clean_ofm_with_frontmatter() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
  <title>Rust Systems Guide</title>
  <meta name="author" content="Ada Lovelace">
  <meta property="article:published_time" content="2026-03-15T14:00:00Z">
  <meta name="keywords" content="Rust, Systems Programming, Web Clipper">
  <style>body { color: red; }</style>
  <script>alert('xss')</script>
</head>
<body>
  <nav><a href="/home">Home</a><a href="/about">About</a></nav>
  <article>
    <h1>Rust Systems Guide</h1>
    <p>Read <strong>carefully</strong> with <mark>highlights</mark> and <a href="/docs/ownership">Ownership</a>.</p>
    <ul>
      <li>Top item
        <ol>
          <li>Nested first</li>
          <li>Nested second</li>
        </ol>
      </li>
      <li><input type="checkbox" checked> Done task</li>
      <li><input type="checkbox"> Open task</li>
    </ul>
    <pre><code class="language-rust">fn main() {
    println!("hello");
}</code></pre>
    <table>
      <thead><tr><th align="left">Tool</th><th align="right">Speed</th></tr></thead>
      <tbody><tr><td>obsidian-rs</td><td>0.63ms</td></tr></tbody>
    </table>
    <div class="callout callout-warning" data-callout="warning">
      <div class="callout-title">Watch out</div>
      <p>Avoid unsafe blocks.</p>
    </div>
    <img src="/img/arch.png" alt="Architecture">
    <a href="javascript:alert(1)">Evil Link</a>
    <img src="javascript:alert(2)" alt="Evil Img">
    <img src="data:image/svg+xml,<svg onload=alert(1)>" alt="Evil SVG">
  </article>
  <footer>Copyright 2026 Noise</footer>
</body>
</html>"#;

        let res = clip_html_to_ofm(
            html,
            &ClipOptions {
                source_url: Some("https://example.org/blog/rust-guide".to_string()),
                clipped_date: Some("2026-12-10".to_string()),
                ..ClipOptions::default()
            },
        );

        assert_eq!(res.frontmatter.title, "Rust Systems Guide");
        assert_eq!(
            res.frontmatter.source.as_deref(),
            Some("https://example.org/blog/rust-guide")
        );
        assert_eq!(res.frontmatter.author.as_deref(), Some("Ada Lovelace"));
        assert_eq!(res.frontmatter.published.as_deref(), Some("2026-03-15"));
        assert_eq!(res.frontmatter.clipped, "2026-12-10");
        assert_eq!(
            res.frontmatter.tags,
            vec!["rust", "systems-programming", "web-clipper"]
        );

        assert!(res.markdown.contains("# Rust Systems Guide"));
        assert!(res.markdown.contains(
            "**carefully** with ==highlights== and [Ownership](https://example.org/docs/ownership)"
        ));
        assert!(res.markdown.contains("  1. Nested first"));
        assert!(res.markdown.contains("- [x] Done task"));
        assert!(res.markdown.contains("- [ ] Open task"));
        assert!(res
            .markdown
            .contains("```rust\nfn main() {\n    println!(\"hello\");\n}\n```"));
        assert!(res
            .markdown
            .contains("| Tool | Speed |\n| :--- | ---: |\n| obsidian-rs | 0.63ms |"));
        assert!(res
            .markdown
            .contains("> [!warning] Watch out\n> Avoid unsafe blocks."));
        assert!(res
            .markdown
            .contains("![Architecture](https://example.org/img/arch.png)"));

        // Strict XSS & noise stripping
        assert!(!res.markdown.contains("alert("));
        assert!(!res.markdown.contains("javascript:"));
        assert!(!res.markdown.contains("svg+xml"));
        assert!(!res.markdown.contains("Copyright 2026 Noise"));
        assert!(!res.markdown.contains("color: red"));
        assert_eq!(res.stripped_dangerous_urls, 3);
    }

    proptest! {
        #[test]
        fn clipper_never_panics_and_strips_script_and_javascript_urls(
            payload in "[^<]{0,60}",
            title in "[a-zA-Z0-9 ]{1,30}",
        ) {
            let html = format!(
                "<html><head><title>{title}</title></head><body><script>alert('{payload}')</script><p><a href=\"javascript:alert(1)\">click</a><img src=\"javascript:evil()\" alt=\"x\">{payload}</p></body></html>"
            );
            let res = clip_html_to_ofm(&html, &ClipOptions {
                clipped_date: Some("2026-12-10".to_string()),
                ..ClipOptions::default()
            });
            prop_assert!(!res.markdown.to_lowercase().contains("<script"));
            prop_assert!(!res.markdown.to_lowercase().contains("javascript:"));
            prop_assert!(res.markdown.starts_with("---\n"));
        }
    }
}
