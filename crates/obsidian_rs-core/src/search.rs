use crate::error::VaultError;
use crate::parser::{strip_obsidian_comments, Note};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub name: String,
    pub matching_lines: Vec<usize>,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchExpr {
    All,
    And(Vec<SearchExpr>),
    Or(Vec<SearchExpr>),
    Not(Box<SearchExpr>),
    Tag(String),
    Path(String),
    File(String),
    Line(Vec<LineTerm>),
    Phrase(String),
    Term(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineTerm {
    Include(String),
    Exclude(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SearchToken {
    LParen,
    RParen,
    Or,
    Not,
    Operator { key: String, val: String },
    LineGroup(String),
    Phrase(String),
    Word(String),
}

/// Parse an Obsidian search query string into a `SearchExpr` AST.
pub fn parse_search_query(input: &str) -> Result<SearchExpr, VaultError> {
    let tokens = tokenize_search(input)?;
    if tokens.is_empty() {
        return Ok(SearchExpr::All);
    }
    let mut parser = SearchParser { tokens, pos: 0 };
    let expr = parser.parse_or()?;
    Ok(expr)
}

/// Evaluate a parsed search expression across all notes in deterministic path order.
pub fn execute_search(
    notes: &BTreeMap<String, Note>,
    query: &str,
) -> Result<Vec<SearchHit>, VaultError> {
    let expr = parse_search_query(query)?;
    let mut hits = Vec::new();
    for note in notes.values() {
        let visible: Cow<'_, str> = if note.content.contains("%%") {
            Cow::Owned(strip_obsidian_comments(&note.content))
        } else {
            Cow::Borrowed(note.content.as_str())
        };
        if eval_note(&expr, note, &visible) {
            let matching_lines = collect_matching_lines(&expr, &visible);
            let snippet = matching_lines
                .first()
                .and_then(|&ln| visible.lines().nth(ln.saturating_sub(1)))
                .map(|s| s.trim().to_string());
            hits.push(SearchHit {
                path: note.path.clone(),
                name: note.name.clone(),
                matching_lines,
                snippet,
            });
        }
    }
    Ok(hits)
}

fn tokenize_search(input: &str) -> Result<Vec<SearchToken>, VaultError> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    while i < n {
        let ch = match chars.get(i).copied() {
            Some(c) => c,
            None => break,
        };

        if ch.is_whitespace() {
            i += 1;
            continue;
        }

        if ch == '(' {
            tokens.push(SearchToken::LParen);
            i += 1;
            continue;
        }
        if ch == ')' {
            tokens.push(SearchToken::RParen);
            i += 1;
            continue;
        }

        // Unary negation prefix `-` before a token or group
        if ch == '-' && chars.get(i + 1).is_some_and(|c| !c.is_whitespace()) {
            tokens.push(SearchToken::Not);
            i += 1;
            continue;
        }

        // Quoted phrase `"exact phrase"`
        if ch == '"' {
            let (phrase, next_i) = read_quoted(&chars, i)?;
            tokens.push(SearchToken::Phrase(phrase));
            i = next_i;
            continue;
        }

        // Read bare word or operator `key:value` / `line:(...)`
        let start = i;
        while let Some(&c) = chars.get(i) {
            if c.is_whitespace() || c == '(' || c == ')' || c == ':' {
                break;
            }
            i += 1;
        }

        let word: String = chars.get(start..i).unwrap_or(&[]).iter().collect();

        if chars.get(i) == Some(&':') && is_search_operator(&word) {
            let key = word.to_lowercase();
            i += 1; // skip ':'

            if key == "line" && chars.get(i) == Some(&'(') {
                // Capture balanced `(...)` body for `line:(...)`
                let (inner, next_i) = read_paren_group(&chars, i)?;
                tokens.push(SearchToken::LineGroup(inner));
                i = next_i;
                continue;
            }

            let val = if chars.get(i) == Some(&'"') {
                let (quoted, next_i) = read_quoted(&chars, i)?;
                i = next_i;
                quoted
            } else {
                let vstart = i;
                while let Some(&c) = chars.get(i) {
                    if c.is_whitespace() || c == ')' {
                        break;
                    }
                    i += 1;
                }
                chars.get(vstart..i).unwrap_or(&[]).iter().collect()
            };

            if key == "line" {
                tokens.push(SearchToken::LineGroup(val));
            } else {
                tokens.push(SearchToken::Operator { key, val });
            }
            continue;
        }

        // If `:` followed a non-operator word (e.g. `12:30` or `foo:bar`), keep reading word
        if chars.get(i) == Some(&':') {
            while let Some(&c) = chars.get(i) {
                if c.is_whitespace() || c == '(' || c == ')' {
                    break;
                }
                i += 1;
            }
            let full_word: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
            if full_word.eq_ignore_ascii_case("OR") {
                tokens.push(SearchToken::Or);
            } else if !full_word.is_empty() {
                tokens.push(SearchToken::Word(full_word));
            }
            continue;
        }

        if word.eq_ignore_ascii_case("OR") {
            tokens.push(SearchToken::Or);
        } else if !word.is_empty() {
            tokens.push(SearchToken::Word(word));
        }
    }

    Ok(tokens)
}

fn is_search_operator(word: &str) -> bool {
    matches!(
        word.to_lowercase().as_str(),
        "tag" | "path" | "file" | "line"
    )
}

fn read_quoted(chars: &[char], start: usize) -> Result<(String, usize), VaultError> {
    let mut i = start + 1;
    let mut out = String::new();
    while let Some(&c) = chars.get(i) {
        if c == '\\' {
            if let Some(&next) = chars.get(i + 1) {
                out.push(next);
                i += 2;
                continue;
            }
        }
        if c == '"' {
            return Ok((out, i + 1));
        }
        out.push(c);
        i += 1;
    }
    Err(VaultError::SearchParse("unterminated quoted string".into()))
}

fn read_paren_group(chars: &[char], start: usize) -> Result<(String, usize), VaultError> {
    let mut i = start + 1;
    let mut depth = 1usize;
    let mut in_quote = false;
    let mut out = String::new();

    while let Some(&c) = chars.get(i) {
        if c == '"' {
            in_quote = !in_quote;
            out.push(c);
            i += 1;
            continue;
        }
        if !in_quote {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    return Ok((out, i + 1));
                }
            }
        }
        out.push(c);
        i += 1;
    }
    Err(VaultError::SearchParse(
        "unterminated parenthesized group in line:()".into(),
    ))
}

struct SearchParser {
    tokens: Vec<SearchToken>,
    pos: usize,
}

impl SearchParser {
    fn peek(&self) -> Option<&SearchToken> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<SearchToken> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn parse_or(&mut self) -> Result<SearchExpr, VaultError> {
        let mut branches = vec![self.parse_and()?];
        while matches!(self.peek(), Some(SearchToken::Or)) {
            self.next();
            branches.push(self.parse_and()?);
        }
        if branches.len() == 1 {
            Ok(branches.into_iter().next().unwrap_or(SearchExpr::All))
        } else {
            Ok(SearchExpr::Or(branches))
        }
    }

    fn parse_and(&mut self) -> Result<SearchExpr, VaultError> {
        let mut terms = Vec::new();
        while let Some(tok) = self.peek() {
            if matches!(tok, SearchToken::Or | SearchToken::RParen) {
                break;
            }
            terms.push(self.parse_unary()?);
        }
        if terms.is_empty() {
            Ok(SearchExpr::All)
        } else if terms.len() == 1 {
            Ok(terms.into_iter().next().unwrap_or(SearchExpr::All))
        } else {
            Ok(SearchExpr::And(terms))
        }
    }

    fn parse_unary(&mut self) -> Result<SearchExpr, VaultError> {
        if matches!(self.peek(), Some(SearchToken::Not)) {
            self.next();
            let inner = self.parse_unary()?;
            return Ok(SearchExpr::Not(Box::new(inner)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<SearchExpr, VaultError> {
        match self.next() {
            Some(SearchToken::LParen) => {
                let inner = self.parse_or()?;
                if matches!(self.peek(), Some(SearchToken::RParen)) {
                    self.next();
                } else {
                    return Err(VaultError::SearchParse("expected ')'".into()));
                }
                Ok(inner)
            }
            Some(SearchToken::Operator { key, val }) => match key.as_str() {
                "tag" => Ok(SearchExpr::Tag(val.trim_start_matches('#').to_lowercase())),
                "path" => Ok(SearchExpr::Path(val.to_lowercase())),
                "file" => Ok(SearchExpr::File(val.to_lowercase())),
                _ => Ok(SearchExpr::Term(val.to_lowercase())),
            },
            Some(SearchToken::LineGroup(inner)) => {
                let terms = parse_line_terms(&inner)?;
                Ok(SearchExpr::Line(terms))
            }
            Some(SearchToken::Phrase(p)) => Ok(SearchExpr::Phrase(p.to_lowercase())),
            Some(SearchToken::Word(w)) => Ok(SearchExpr::Term(w.to_lowercase())),
            Some(SearchToken::RParen) => Err(VaultError::SearchParse("unexpected ')'".into())),
            Some(SearchToken::Or) => Err(VaultError::SearchParse("unexpected OR".into())),
            Some(SearchToken::Not) => Err(VaultError::SearchParse("dangling '-'".into())),
            None => Ok(SearchExpr::All),
        }
    }
}

fn parse_line_terms(inner: &str) -> Result<Vec<LineTerm>, VaultError> {
    let mut terms = Vec::new();
    let chars: Vec<char> = inner.chars().collect();
    let n = chars.len();
    let mut i = 0usize;

    while i < n {
        while chars.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
        }
        if i >= n {
            break;
        }
        let negated =
            if chars.get(i) == Some(&'-') && chars.get(i + 1).is_some_and(|c| !c.is_whitespace()) {
                i += 1;
                true
            } else {
                false
            };

        let val = if chars.get(i) == Some(&'"') {
            let (q, next_i) = read_quoted(&chars, i)?;
            i = next_i;
            q.to_lowercase()
        } else {
            let start = i;
            while chars.get(i).is_some_and(|c| !c.is_whitespace()) {
                i += 1;
            }
            chars
                .get(start..i)
                .unwrap_or(&[])
                .iter()
                .collect::<String>()
                .to_lowercase()
        };

        if !val.is_empty() {
            if negated {
                terms.push(LineTerm::Exclude(val));
            } else {
                terms.push(LineTerm::Include(val));
            }
        }
    }

    Ok(terms)
}

fn eval_note(expr: &SearchExpr, note: &Note, visible_content: &str) -> bool {
    match expr {
        SearchExpr::All => true,
        SearchExpr::And(parts) => parts.iter().all(|p| eval_note(p, note, visible_content)),
        SearchExpr::Or(parts) => parts.iter().any(|p| eval_note(p, note, visible_content)),
        SearchExpr::Not(inner) => !eval_note(inner, note, visible_content),
        SearchExpr::Tag(tag) => note.has_tag(tag),
        SearchExpr::Path(needle) => note.path.to_lowercase().contains(needle),
        SearchExpr::File(needle) => note.name.to_lowercase().contains(needle),
        SearchExpr::Line(terms) => visible_content
            .lines()
            .any(|line| line_matches(line, terms)),
        SearchExpr::Phrase(phrase) => {
            visible_content.to_lowercase().contains(phrase)
                || note.name.to_lowercase().contains(phrase)
        }
        SearchExpr::Term(word) => {
            visible_content.to_lowercase().contains(word) || note.path.to_lowercase().contains(word)
        }
    }
}

fn line_matches(line: &str, terms: &[LineTerm]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let lower = line.to_lowercase();
    terms.iter().all(|t| match t {
        LineTerm::Include(s) => lower.contains(s),
        LineTerm::Exclude(s) => !lower.contains(s),
    })
}

fn collect_matching_lines(expr: &SearchExpr, visible_content: &str) -> Vec<usize> {
    let mut lines = Vec::new();
    for (idx, line) in visible_content.lines().enumerate() {
        if expr_matches_line(expr, line) {
            lines.push(idx + 1);
            if lines.len() >= 10 {
                break;
            }
        }
    }
    lines
}

fn expr_matches_line(expr: &SearchExpr, line: &str) -> bool {
    let lower = line.to_lowercase();
    match expr {
        SearchExpr::Line(terms) => line_matches(line, terms),
        SearchExpr::Phrase(p) => lower.contains(p),
        SearchExpr::Term(w) => lower.contains(w),
        SearchExpr::And(parts) | SearchExpr::Or(parts) => {
            parts.iter().any(|p| expr_matches_line(p, line))
        }
        _ => false,
    }
}
