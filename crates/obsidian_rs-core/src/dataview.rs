use crate::error::VaultError;
use crate::graph::VaultGraph;
use crate::parser::{Note, Task};
use crate::yaml::YamlValue;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataviewListItem {
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<YamlValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataviewResult {
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<YamlValue>>,
    },
    List {
        items: Vec<DataviewListItem>,
    },
    Task {
        tasks: Vec<Task>,
    },
}

impl DataviewResult {
    /// Render the query result as clean Markdown (table, bullet list, or task list).
    pub fn render_markdown(&self) -> String {
        match self {
            DataviewResult::Table { headers, rows } => {
                if headers.is_empty() {
                    return String::new();
                }
                let mut out = String::new();
                out.push_str("| ");
                out.push_str(&headers.join(" | "));
                out.push_str(" |\n| ");
                let sep: Vec<&str> = headers.iter().map(|_| "---").collect();
                out.push_str(&sep.join(" | "));
                out.push_str(" |\n");
                for row in rows {
                    let cells: Vec<String> = row
                        .iter()
                        .map(|v| v.display_string().replace('|', "\\|"))
                        .collect();
                    out.push_str("| ");
                    out.push_str(&cells.join(" | "));
                    out.push_str(" |\n");
                }
                out
            }
            DataviewResult::List { items } => {
                let mut out = String::new();
                for item in items {
                    match &item.value {
                        Some(v) => {
                            out.push_str(&format!("- {}: {}\n", item.file, v.display_string()));
                        }
                        None => {
                            out.push_str(&format!("- {}\n", item.file));
                        }
                    }
                }
                out
            }
            DataviewResult::Task { tasks } => {
                let mut out = String::new();
                for task in tasks {
                    out.push_str(&format!(
                        "- [{}] {} ({}:{})\n",
                        task.status_char, task.text, task.path, task.line
                    ));
                }
                out
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataviewQuery {
    pub mode: QueryMode,
    pub from: Option<SourceExpr>,
    pub where_clause: Option<Expr>,
    pub sort: Vec<SortKey>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum QueryMode {
    Table {
        without_id: bool,
        columns: Vec<TableColumn>,
    },
    List {
        expr: Option<Expr>,
    },
    Task,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub expr: Expr,
    pub header: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub expr: Expr,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceExpr {
    Tag(String),
    Folder(String),
    IncomingLink(String),
    OutgoingLink(String),
    Not(Box<SourceExpr>),
    And(Box<SourceExpr>, Box<SourceExpr>),
    Or(Box<SourceExpr>, Box<SourceExpr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Literal(YamlValue),
    Field(String),
    UnaryNot(Box<Expr>),
    UnaryNeg(Box<Expr>),
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
    List(Vec<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    String(String),
    Tag(String),
    Wikilink(String),
    Int(i64),
    Float(f64),
    Comma,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Bang,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    Plus,
    Minus,
    Star,
    Slash,
}

/// Parse a Dataview query string (`TABLE`, `LIST`, or `TASK` with `FROM`, `WHERE`, `SORT`, `LIMIT`).
pub fn parse_dataview_query(input: &str) -> Result<DataviewQuery, VaultError> {
    let tokens = tokenize_dataview(input)?;
    if tokens.is_empty() {
        return Err(VaultError::DataviewParse("empty dataview query".into()));
    }
    let mut parser = DvParser { tokens, pos: 0 };
    parser.parse_query()
}

/// Parse and execute a Dataview query against an indexed vault.
pub fn execute_dataview(
    notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
    query_str: &str,
) -> Result<DataviewResult, VaultError> {
    let query = parse_dataview_query(query_str)?;
    eval_dataview_query(notes, graph, &query)
}

pub fn eval_dataview_query(
    notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
    query: &DataviewQuery,
) -> Result<DataviewResult, VaultError> {
    // 1. Filter notes by FROM
    let mut matching_notes: Vec<&Note> = notes
        .values()
        .filter(|note| match &query.from {
            Some(src) => eval_source(src, note, notes, graph),
            None => true,
        })
        .collect();

    match &query.mode {
        QueryMode::Task => {
            let mut tasks: Vec<(&Note, &Task)> = Vec::new();
            for note in matching_notes {
                for task in &note.tasks {
                    let ctx = EvalContext::Task { note, task, graph };
                    let keep = match &query.where_clause {
                        Some(w) => is_truthy(&eval_expr(w, &ctx)),
                        None => true,
                    };
                    if keep {
                        tasks.push((note, task));
                    }
                }
            }

            if !query.sort.is_empty() {
                tasks.sort_by(|(na, ta), (nb, tb)| {
                    let ca = EvalContext::Task {
                        note: na,
                        task: ta,
                        graph,
                    };
                    let cb = EvalContext::Task {
                        note: nb,
                        task: tb,
                        graph,
                    };
                    for key in &query.sort {
                        let va = eval_expr(&key.expr, &ca);
                        let vb = eval_expr(&key.expr, &cb);
                        let ord = compare_values(&va, &vb);
                        let ord = if key.descending { ord.reverse() } else { ord };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    ta.path.cmp(&tb.path).then_with(|| ta.line.cmp(&tb.line))
                });
            }

            if let Some(limit) = query.limit {
                tasks.truncate(limit);
            }

            Ok(DataviewResult::Task {
                tasks: tasks.into_iter().map(|(_, t)| t.clone()).collect(),
            })
        }

        QueryMode::List { expr } => {
            matching_notes.retain(|note| match &query.where_clause {
                Some(w) => is_truthy(&eval_expr(w, &EvalContext::Note { note, graph })),
                None => true,
            });

            sort_notes(&mut matching_notes, &query.sort, graph);
            if let Some(limit) = query.limit {
                matching_notes.truncate(limit);
            }

            let items = matching_notes
                .into_iter()
                .map(|note| {
                    let value = expr
                        .as_ref()
                        .map(|e| eval_expr(e, &EvalContext::Note { note, graph }));
                    DataviewListItem {
                        file: note.path.clone(),
                        value,
                    }
                })
                .collect();

            Ok(DataviewResult::List { items })
        }

        QueryMode::Table {
            without_id,
            columns,
        } => {
            matching_notes.retain(|note| match &query.where_clause {
                Some(w) => is_truthy(&eval_expr(w, &EvalContext::Note { note, graph })),
                None => true,
            });

            sort_notes(&mut matching_notes, &query.sort, graph);
            if let Some(limit) = query.limit {
                matching_notes.truncate(limit);
            }

            let mut headers = Vec::new();
            if !without_id {
                headers.push("File".to_string());
            }
            for col in columns {
                headers.push(col.header.clone());
            }

            let mut rows = Vec::with_capacity(matching_notes.len());
            for note in matching_notes {
                let ctx = EvalContext::Note { note, graph };
                let mut row = Vec::with_capacity(headers.len());
                if !without_id {
                    row.push(YamlValue::String(note.path.clone()));
                }
                for col in columns {
                    row.push(eval_expr(&col.expr, &ctx));
                }
                rows.push(row);
            }

            Ok(DataviewResult::Table { headers, rows })
        }
    }
}

fn sort_notes(notes: &mut Vec<&Note>, sort_keys: &[SortKey], graph: &VaultGraph) {
    if sort_keys.is_empty() {
        return;
    }
    notes.sort_by(|a, b| {
        let ca = EvalContext::Note { note: a, graph };
        let cb = EvalContext::Note { note: b, graph };
        for key in sort_keys {
            let va = eval_expr(&key.expr, &ca);
            let vb = eval_expr(&key.expr, &cb);
            let ord = compare_values(&va, &vb);
            let ord = if key.descending { ord.reverse() } else { ord };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.path.cmp(&b.path)
    });
}

fn eval_source(
    src: &SourceExpr,
    note: &Note,
    all_notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
) -> bool {
    match src {
        SourceExpr::Tag(tag) => note.has_tag(tag),
        SourceExpr::Folder(folder) => {
            let clean = folder.trim().trim_matches('/').to_lowercase();
            if clean.is_empty() {
                return true;
            }
            let note_folder = note.folder.to_lowercase();
            note_folder == clean
                || (note_folder.starts_with(&clean)
                    && note_folder.as_bytes().get(clean.len()) == Some(&b'/'))
        }
        SourceExpr::IncomingLink(target) => {
            if let Some(resolved) = resolve_source_note_path(target, all_notes) {
                graph
                    .backlinks
                    .get(&resolved)
                    .is_some_and(|set| set.contains(&note.path))
            } else {
                false
            }
        }
        SourceExpr::OutgoingLink(target) => {
            if let Some(resolved) = resolve_source_note_path(target, all_notes) {
                graph
                    .outgoing_links
                    .get(&resolved)
                    .is_some_and(|set| set.contains(&note.path))
            } else {
                false
            }
        }
        SourceExpr::Not(inner) => !eval_source(inner, note, all_notes, graph),
        SourceExpr::And(a, b) => {
            eval_source(a, note, all_notes, graph) && eval_source(b, note, all_notes, graph)
        }
        SourceExpr::Or(a, b) => {
            eval_source(a, note, all_notes, graph) || eval_source(b, note, all_notes, graph)
        }
    }
}

fn resolve_source_note_path(target: &str, notes: &BTreeMap<String, Note>) -> Option<String> {
    let lower = target.trim().trim_end_matches(".md").to_lowercase();
    for (path, note) in notes {
        let p_no_md = path.trim_end_matches(".md").to_lowercase();
        if p_no_md == lower || note.name.to_lowercase() == lower {
            return Some(path.clone());
        }
    }
    None
}

enum EvalContext<'a> {
    Note {
        note: &'a Note,
        graph: &'a VaultGraph,
    },
    Task {
        note: &'a Note,
        task: &'a Task,
        graph: &'a VaultGraph,
    },
}

fn eval_expr(expr: &Expr, ctx: &EvalContext<'_>) -> YamlValue {
    match expr {
        Expr::Literal(v) => v.clone(),
        Expr::Field(name) => resolve_field(name, ctx),
        Expr::UnaryNot(inner) => YamlValue::Bool(!is_truthy(&eval_expr(inner, ctx))),
        Expr::UnaryNeg(inner) => match eval_expr(inner, ctx) {
            YamlValue::Int(i) => YamlValue::Int(i.saturating_neg()),
            YamlValue::Float(f) => YamlValue::Float(-f),
            _ => YamlValue::Null,
        },
        Expr::List(items) => YamlValue::List(items.iter().map(|e| eval_expr(e, ctx)).collect()),
        Expr::Binary { op, left, right } => match op {
            BinOp::Or => YamlValue::Bool(
                is_truthy(&eval_expr(left, ctx)) || is_truthy(&eval_expr(right, ctx)),
            ),
            BinOp::And => YamlValue::Bool(
                is_truthy(&eval_expr(left, ctx)) && is_truthy(&eval_expr(right, ctx)),
            ),
            BinOp::Eq => {
                YamlValue::Bool(values_equal(&eval_expr(left, ctx), &eval_expr(right, ctx)))
            }
            BinOp::Neq => {
                YamlValue::Bool(!values_equal(&eval_expr(left, ctx), &eval_expr(right, ctx)))
            }
            BinOp::Lt => YamlValue::Bool(
                compare_for_order(&eval_expr(left, ctx), &eval_expr(right, ctx))
                    == Some(Ordering::Less),
            ),
            BinOp::Lte => YamlValue::Bool(matches!(
                compare_for_order(&eval_expr(left, ctx), &eval_expr(right, ctx)),
                Some(Ordering::Less | Ordering::Equal)
            )),
            BinOp::Gt => YamlValue::Bool(
                compare_for_order(&eval_expr(left, ctx), &eval_expr(right, ctx))
                    == Some(Ordering::Greater),
            ),
            BinOp::Gte => YamlValue::Bool(matches!(
                compare_for_order(&eval_expr(left, ctx), &eval_expr(right, ctx)),
                Some(Ordering::Greater | Ordering::Equal)
            )),
            BinOp::Add => eval_add(&eval_expr(left, ctx), &eval_expr(right, ctx)),
            BinOp::Sub => eval_num_op(&eval_expr(left, ctx), &eval_expr(right, ctx), |a, b| a - b),
            BinOp::Mul => eval_num_op(&eval_expr(left, ctx), &eval_expr(right, ctx), |a, b| a * b),
            BinOp::Div => {
                let l = eval_expr(left, ctx);
                let r = eval_expr(right, ctx);
                match (l.as_f64(), r.as_f64()) {
                    (Some(a), Some(b)) if b != 0.0 => YamlValue::Float(a / b),
                    _ => YamlValue::Null,
                }
            }
        },
        Expr::Call { name, args } => eval_function(name, args, ctx),
    }
}

fn resolve_field(name: &str, ctx: &EvalContext<'_>) -> YamlValue {
    let lower = name.to_lowercase();
    let (note, graph) = match ctx {
        EvalContext::Note { note, graph } => (*note, *graph),
        EvalContext::Task { note, task, graph } => {
            // Task-specific fields take priority in TASK queries
            match lower.as_str() {
                "completed" | "checked" => return YamlValue::Bool(task.completed),
                "text" => return YamlValue::String(task.text.clone()),
                "status" => return YamlValue::String(task.status_char.to_string()),
                "line" => return YamlValue::Int(task.line as i64),
                "path" => return YamlValue::String(task.path.clone()),
                "tags" => {
                    return YamlValue::List(
                        task.tags
                            .iter()
                            .map(|t| YamlValue::String(t.clone()))
                            .collect(),
                    );
                }
                _ => {
                    if let Some(v) = crate::parser::lookup_map_path(&task.inline_fields, name) {
                        return v.clone();
                    }
                }
            }
            (*note, *graph)
        }
    };

    // Built-in `file.*` metadata fields
    if let Some(sub) = lower.strip_prefix("file.") {
        return match sub {
            "name" | "title" => YamlValue::String(note.name.clone()),
            "path" => YamlValue::String(note.path.clone()),
            "folder" => YamlValue::String(note.folder.clone()),
            "size" => YamlValue::Int(note.size_bytes as i64),
            "tags" | "etags" => YamlValue::List(
                note.tags
                    .iter()
                    .map(|t| YamlValue::String(format!("#{t}")))
                    .collect(),
            ),
            "aliases" => YamlValue::List(
                note.aliases
                    .iter()
                    .map(|a| YamlValue::String(a.clone()))
                    .collect(),
            ),
            "outlinks" | "links" => YamlValue::List(
                graph
                    .outgoing_links
                    .get(&note.path)
                    .map(|s| s.iter().map(|p| YamlValue::String(p.clone())).collect())
                    .unwrap_or_default(),
            ),
            "inlinks" => YamlValue::List(
                graph
                    .backlinks
                    .get(&note.path)
                    .map(|s| s.iter().map(|p| YamlValue::String(p.clone())).collect())
                    .unwrap_or_default(),
            ),
            "tasks" => YamlValue::Int(note.tasks.len() as i64),
            _ => YamlValue::Null,
        };
    }

    if lower == "tags" {
        return YamlValue::List(
            note.tags
                .iter()
                .map(|t| YamlValue::String(t.clone()))
                .collect(),
        );
    }

    note.get_property(name).cloned().unwrap_or(YamlValue::Null)
}

fn eval_function(name: &str, args: &[Expr], ctx: &EvalContext<'_>) -> YamlValue {
    let evaled: Vec<YamlValue> = args.iter().map(|a| eval_expr(a, ctx)).collect();
    match name.to_lowercase().as_str() {
        "contains" | "icontains" => {
            let (Some(hay), Some(needle)) = (evaled.first(), evaled.get(1)) else {
                return YamlValue::Bool(false);
            };
            let case_insensitive = name.eq_ignore_ascii_case("icontains");
            let found = match hay {
                YamlValue::List(items) => items.iter().any(|item| {
                    if case_insensitive {
                        item.display_string()
                            .eq_ignore_ascii_case(&needle.display_string())
                    } else {
                        values_equal(item, needle)
                            || item
                                .display_string()
                                .trim_start_matches('#')
                                .eq_ignore_ascii_case(
                                    needle.display_string().trim_start_matches('#'),
                                )
                    }
                }),
                YamlValue::String(s) => {
                    let n = needle.display_string();
                    if case_insensitive {
                        s.to_lowercase().contains(&n.to_lowercase())
                    } else {
                        s.contains(&n)
                    }
                }
                YamlValue::Map(map) => map.contains_key(&needle.display_string()),
                _ => false,
            };
            YamlValue::Bool(found)
        }
        "startswith" => {
            let (Some(s), Some(p)) = (evaled.first(), evaled.get(1)) else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(s.display_string().starts_with(&p.display_string()))
        }
        "endswith" => {
            let (Some(s), Some(p)) = (evaled.first(), evaled.get(1)) else {
                return YamlValue::Bool(false);
            };
            YamlValue::Bool(s.display_string().ends_with(&p.display_string()))
        }
        "length" => match evaled.first() {
            Some(YamlValue::List(v)) => YamlValue::Int(v.len() as i64),
            Some(YamlValue::String(s)) => YamlValue::Int(s.chars().count() as i64),
            Some(YamlValue::Map(m)) => YamlValue::Int(m.len() as i64),
            _ => YamlValue::Int(0),
        },
        "lower" => evaled
            .first()
            .map(|v| YamlValue::String(v.display_string().to_lowercase()))
            .unwrap_or(YamlValue::Null),
        "upper" => evaled
            .first()
            .map(|v| YamlValue::String(v.display_string().to_uppercase()))
            .unwrap_or(YamlValue::Null),
        "date" | "string" => evaled
            .first()
            .map(|v| YamlValue::String(v.display_string()))
            .unwrap_or(YamlValue::Null),
        "number" => match evaled.first() {
            Some(YamlValue::Int(i)) => YamlValue::Int(*i),
            Some(YamlValue::Float(f)) => YamlValue::Float(*f),
            Some(YamlValue::String(s)) => {
                if let Ok(i) = s.trim().parse::<i64>() {
                    YamlValue::Int(i)
                } else if let Ok(f) = s.trim().parse::<f64>() {
                    if f.is_finite() {
                        YamlValue::Float(f)
                    } else {
                        YamlValue::Null
                    }
                } else {
                    YamlValue::Null
                }
            }
            _ => YamlValue::Null,
        },
        "default" => match (evaled.first(), evaled.get(1)) {
            (Some(YamlValue::Null), Some(fallback)) => fallback.clone(),
            (Some(v), _) => v.clone(),
            _ => YamlValue::Null,
        },
        _ => YamlValue::Null,
    }
}

fn is_truthy(v: &YamlValue) -> bool {
    match v {
        YamlValue::Null => false,
        YamlValue::Bool(b) => *b,
        YamlValue::Int(i) => *i != 0,
        YamlValue::Float(f) => *f != 0.0 && !f.is_nan(),
        YamlValue::String(s) => !s.is_empty(),
        YamlValue::List(items) => !items.is_empty(),
        YamlValue::Map(map) => !map.is_empty(),
    }
}

fn values_equal(a: &YamlValue, b: &YamlValue) -> bool {
    match (a, b) {
        (YamlValue::Null, YamlValue::Null) => true,
        (YamlValue::Bool(x), YamlValue::Bool(y)) => x == y,
        (YamlValue::Int(x), YamlValue::Int(y)) => x == y,
        (YamlValue::Int(x), YamlValue::Float(y)) => (*x as f64 - *y).abs() < f64::EPSILON,
        (YamlValue::Float(x), YamlValue::Int(y)) => (*x - *y as f64).abs() < f64::EPSILON,
        (YamlValue::Float(x), YamlValue::Float(y)) => (*x - *y).abs() < f64::EPSILON,
        (YamlValue::String(x), YamlValue::String(y)) => x == y,
        (YamlValue::List(x), YamlValue::List(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(l, r)| values_equal(l, r))
        }
        (YamlValue::Map(x), YamlValue::Map(y)) => x == y,
        _ => false,
    }
}

fn compare_for_order(a: &YamlValue, b: &YamlValue) -> Option<Ordering> {
    match (a, b) {
        (YamlValue::Int(x), YamlValue::Int(y)) => Some(x.cmp(y)),
        (YamlValue::Int(x), YamlValue::Float(y)) => (*x as f64).partial_cmp(y),
        (YamlValue::Float(x), YamlValue::Int(y)) => x.partial_cmp(&(*y as f64)),
        (YamlValue::Float(x), YamlValue::Float(y)) => x.partial_cmp(y),
        (YamlValue::String(x), YamlValue::String(y)) => Some(x.cmp(y)),
        (YamlValue::Bool(x), YamlValue::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

fn compare_values(a: &YamlValue, b: &YamlValue) -> Ordering {
    if let Some(ord) = compare_for_order(a, b) {
        return ord;
    }
    type_rank(a)
        .cmp(&type_rank(b))
        .then_with(|| a.display_string().cmp(&b.display_string()))
}

fn type_rank(v: &YamlValue) -> u8 {
    match v {
        YamlValue::Bool(_) => 1,
        YamlValue::Int(_) | YamlValue::Float(_) => 2,
        YamlValue::String(_) => 3,
        YamlValue::List(_) => 4,
        YamlValue::Map(_) => 5,
        YamlValue::Null => 6, // Null sorts last in ascending order
    }
}

fn eval_add(a: &YamlValue, b: &YamlValue) -> YamlValue {
    match (a, b) {
        (YamlValue::Int(x), YamlValue::Int(y)) => YamlValue::Int(x.saturating_add(*y)),
        (YamlValue::String(x), YamlValue::String(y)) => YamlValue::String(format!("{x}{y}")),
        _ => eval_num_op(a, b, |x, y| x + y),
    }
}

fn eval_num_op(a: &YamlValue, b: &YamlValue, f: impl FnOnce(f64, f64) -> f64) -> YamlValue {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => {
            let res = f(x, y);
            if res.is_finite() {
                if a.as_i64().is_some() && b.as_i64().is_some() && res.fract() == 0.0 {
                    YamlValue::Int(res as i64)
                } else {
                    YamlValue::Float(res)
                }
            } else {
                YamlValue::Null
            }
        }
        _ => YamlValue::Null,
    }
}

fn tokenize_dataview(input: &str) -> Result<Vec<Token>, VaultError> {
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

        // Wikilink literal `[[Note]]`
        if ch == '[' && chars.get(i + 1) == Some(&'[') {
            i += 2;
            let start = i;
            let mut closed = false;
            while i + 1 < n {
                if chars.get(i) == Some(&']') && chars.get(i + 1) == Some(&']') {
                    let target: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
                    tokens.push(Token::Wikilink(target.trim().to_string()));
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(VaultError::DataviewParse(
                    "unterminated wikilink '[['".into(),
                ));
            }
            continue;
        }

        // Quoted strings `"..."` or `'...'`
        if ch == '"' || ch == '\'' {
            let quote = ch;
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while let Some(&c) = chars.get(i) {
                if c == '\\' {
                    if let Some(&next) = chars.get(i + 1) {
                        s.push(next);
                        i += 2;
                        continue;
                    }
                }
                if c == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                s.push(c);
                i += 1;
            }
            if !closed {
                return Err(VaultError::DataviewParse(
                    "unterminated string literal".into(),
                ));
            }
            tokens.push(Token::String(s));
            continue;
        }

        // Tag literal `#tag/nested`
        if ch == '#' {
            i += 1;
            let start = i;
            while let Some(&c) = chars.get(i) {
                if c.is_alphanumeric() || matches!(c, '/' | '-' | '_') {
                    i += 1;
                } else {
                    break;
                }
            }
            let tag: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
            if tag.is_empty() {
                return Err(VaultError::DataviewParse("empty tag after '#'".into()));
            }
            tokens.push(Token::Tag(tag));
            continue;
        }

        // Two-char operators
        match (ch, chars.get(i + 1).copied()) {
            ('!', Some('=')) => {
                tokens.push(Token::Neq);
                i += 2;
                continue;
            }
            ('<', Some('=')) => {
                tokens.push(Token::Lte);
                i += 2;
                continue;
            }
            ('>', Some('=')) => {
                tokens.push(Token::Gte);
                i += 2;
                continue;
            }
            ('=', Some('=')) => {
                tokens.push(Token::Eq);
                i += 2;
                continue;
            }
            _ => {}
        }

        // Single-char punctuation & operators
        match ch {
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
                continue;
            }
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
                continue;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
                continue;
            }
            '[' => {
                tokens.push(Token::LBracket);
                i += 1;
                continue;
            }
            ']' => {
                tokens.push(Token::RBracket);
                i += 1;
                continue;
            }
            '!' => {
                tokens.push(Token::Bang);
                i += 1;
                continue;
            }
            '=' => {
                tokens.push(Token::Eq);
                i += 1;
                continue;
            }
            '<' => {
                tokens.push(Token::Lt);
                i += 1;
                continue;
            }
            '>' => {
                tokens.push(Token::Gt);
                i += 1;
                continue;
            }
            '+' => {
                tokens.push(Token::Plus);
                i += 1;
                continue;
            }
            '-' => {
                tokens.push(Token::Minus);
                i += 1;
                continue;
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
                continue;
            }
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Numbers (or ISO dates like `2026-12-31` if passed unquoted to `date(2026-12-31)`)
        if ch.is_ascii_digit() {
            let start = i;
            let mut has_dot = false;
            let mut has_dash = false;
            while let Some(&c) = chars.get(i) {
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' && !has_dot && !has_dash {
                    has_dot = true;
                    i += 1;
                } else if c == '-' && !has_dot && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                {
                    has_dash = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let raw: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
            if has_dash {
                tokens.push(Token::String(raw));
            } else if has_dot {
                let f = raw
                    .parse::<f64>()
                    .map_err(|_| VaultError::DataviewParse(format!("invalid float '{raw}'")))?;
                tokens.push(Token::Float(f));
            } else {
                let v = raw
                    .parse::<i64>()
                    .map_err(|_| VaultError::DataviewParse(format!("invalid integer '{raw}'")))?;
                tokens.push(Token::Int(v));
            }
            continue;
        }

        // Identifiers (supporting dotted paths like `file.name`, `meta.owner`, hyphens inside field names)
        if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while let Some(&c) = chars.get(i) {
                if c.is_alphanumeric() || matches!(c, '_' | '.' | '-') {
                    i += 1;
                } else {
                    break;
                }
            }
            let ident: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
            tokens.push(Token::Ident(ident));
            continue;
        }

        return Err(VaultError::DataviewParse(format!(
            "unexpected character '{ch}'"
        )));
    }

    Ok(tokens)
}

const MAX_EXPR_DEPTH: usize = 64;

struct DvParser {
    tokens: Vec<Token>,
    pos: usize,
}

impl DvParser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        Some(tok)
    }

    fn peek_keyword(&self, kw: &str) -> bool {
        matches!(self.peek(), Some(Token::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }

    fn consume_keyword(&mut self, kw: &str) -> bool {
        if self.peek_keyword(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn is_clause_start(&self) -> bool {
        self.peek_keyword("FROM")
            || self.peek_keyword("WHERE")
            || self.peek_keyword("SORT")
            || self.peek_keyword("LIMIT")
    }

    fn parse_query(&mut self) -> Result<DataviewQuery, VaultError> {
        let mode = if self.consume_keyword("TABLE") {
            let mut without_id = false;
            if self.peek_keyword("WITHOUT") {
                self.pos += 1;
                if !self.consume_keyword("ID") {
                    return Err(VaultError::DataviewParse(
                        "expected ID after WITHOUT".into(),
                    ));
                }
                without_id = true;
            }
            let mut columns = Vec::new();
            while self.peek().is_some() && !self.is_clause_start() {
                let expr = self.parse_expr(0)?;
                let default_header = expr_default_header(&expr);
                let header = if self.consume_keyword("AS") {
                    match self.next() {
                        Some(Token::String(s)) | Some(Token::Ident(s)) => s,
                        _ => {
                            return Err(VaultError::DataviewParse("expected alias after AS".into()))
                        }
                    }
                } else {
                    default_header
                };
                columns.push(TableColumn { expr, header });
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.next();
                } else {
                    break;
                }
            }
            QueryMode::Table {
                without_id,
                columns,
            }
        } else if self.consume_keyword("LIST") {
            let expr = if self.peek().is_some() && !self.is_clause_start() {
                Some(self.parse_expr(0)?)
            } else {
                None
            };
            QueryMode::List { expr }
        } else if self.consume_keyword("TASK") {
            QueryMode::Task
        } else {
            return Err(VaultError::DataviewParse(
                "query must start with TABLE, LIST, or TASK".into(),
            ));
        };

        let mut from = None;
        let mut where_clause = None;
        let mut sort = Vec::new();
        let mut limit = None;

        while self.peek().is_some() {
            if self.consume_keyword("FROM") {
                from = Some(self.parse_source_or(0)?);
            } else if self.consume_keyword("WHERE") {
                let cond = self.parse_expr(0)?;
                where_clause = Some(match where_clause {
                    None => cond,
                    Some(prev) => Expr::Binary {
                        op: BinOp::And,
                        left: Box::new(prev),
                        right: Box::new(cond),
                    },
                });
            } else if self.consume_keyword("SORT") {
                loop {
                    let expr = self.parse_expr(0)?;
                    let descending = if self.consume_keyword("DESC")
                        || self.consume_keyword("DESCENDING")
                    {
                        true
                    } else {
                        let _ = self.consume_keyword("ASC") || self.consume_keyword("ASCENDING");
                        false
                    };
                    sort.push(SortKey { expr, descending });
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
            } else if self.consume_keyword("LIMIT") {
                match self.next() {
                    Some(Token::Int(n)) if n >= 0 => limit = Some(n as usize),
                    _ => {
                        return Err(VaultError::DataviewParse(
                            "expected non-negative integer after LIMIT".into(),
                        ))
                    }
                }
            } else {
                return Err(VaultError::DataviewParse(format!(
                    "unexpected token {:?}",
                    self.peek()
                )));
            }
        }

        Ok(DataviewQuery {
            mode,
            from,
            where_clause,
            sort,
            limit,
        })
    }

    fn parse_source_or(&mut self, depth: usize) -> Result<SourceExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::DataviewParse("FROM expression too deep".into()));
        }
        let mut lhs = self.parse_source_and(depth + 1)?;
        while self.consume_keyword("OR") {
            let rhs = self.parse_source_and(depth + 1)?;
            lhs = SourceExpr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_source_and(&mut self, depth: usize) -> Result<SourceExpr, VaultError> {
        let mut lhs = self.parse_source_unary(depth + 1)?;
        while self.consume_keyword("AND") {
            let rhs = self.parse_source_unary(depth + 1)?;
            lhs = SourceExpr::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_source_unary(&mut self, depth: usize) -> Result<SourceExpr, VaultError> {
        if matches!(self.peek(), Some(Token::Bang | Token::Minus)) || self.peek_keyword("NOT") {
            self.next();
            let inner = self.parse_source_unary(depth + 1)?;
            return Ok(SourceExpr::Not(Box::new(inner)));
        }
        self.parse_source_primary(depth + 1)
    }

    fn parse_source_primary(&mut self, depth: usize) -> Result<SourceExpr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::DataviewParse("FROM expression too deep".into()));
        }
        match self.next() {
            Some(Token::Tag(t)) => Ok(SourceExpr::Tag(t)),
            Some(Token::String(folder)) => Ok(SourceExpr::Folder(folder)),
            Some(Token::Wikilink(target)) => Ok(SourceExpr::IncomingLink(target)),
            Some(Token::Ident(name)) if name.eq_ignore_ascii_case("outgoing") => {
                if !matches!(self.next(), Some(Token::LParen)) {
                    return Err(VaultError::DataviewParse(
                        "expected '(' after outgoing".into(),
                    ));
                }
                let target = match self.next() {
                    Some(Token::Wikilink(t)) | Some(Token::String(t)) => t,
                    _ => {
                        return Err(VaultError::DataviewParse(
                            "expected [[Note]] inside outgoing(...)".into(),
                        ))
                    }
                };
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::DataviewParse(
                        "expected ')' after outgoing(...)".into(),
                    ));
                }
                Ok(SourceExpr::OutgoingLink(target))
            }
            Some(Token::LParen) => {
                let inner = self.parse_source_or(depth + 1)?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::DataviewParse("expected ')' in FROM".into()));
                }
                Ok(inner)
            }
            other => Err(VaultError::DataviewParse(format!(
                "invalid FROM source token: {other:?}"
            ))),
        }
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::DataviewParse("expression too deep".into()));
        }
        self.parse_or(depth + 1)
    }

    fn parse_or(&mut self, depth: usize) -> Result<Expr, VaultError> {
        let mut lhs = self.parse_and(depth + 1)?;
        while self.consume_keyword("OR") {
            let rhs = self.parse_and(depth + 1)?;
            lhs = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_and(&mut self, depth: usize) -> Result<Expr, VaultError> {
        let mut lhs = self.parse_cmp(depth + 1)?;
        while self.consume_keyword("AND") {
            let rhs = self.parse_cmp(depth + 1)?;
            lhs = Expr::Binary {
                op: BinOp::And,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_cmp(&mut self, depth: usize) -> Result<Expr, VaultError> {
        let mut lhs = self.parse_add(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => BinOp::Eq,
                Some(Token::Neq) => BinOp::Neq,
                Some(Token::Lt) => BinOp::Lt,
                Some(Token::Lte) => BinOp::Lte,
                Some(Token::Gt) => BinOp::Gt,
                Some(Token::Gte) => BinOp::Gte,
                _ => break,
            };
            self.next();
            let rhs = self.parse_add(depth + 1)?;
            lhs = Expr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_add(&mut self, depth: usize) -> Result<Expr, VaultError> {
        let mut lhs = self.parse_mul(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinOp::Add,
                Some(Token::Minus) => BinOp::Sub,
                _ => break,
            };
            self.next();
            let rhs = self.parse_mul(depth + 1)?;
            lhs = Expr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self, depth: usize) -> Result<Expr, VaultError> {
        let mut lhs = self.parse_unary(depth + 1)?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinOp::Mul,
                Some(Token::Slash) => BinOp::Div,
                _ => break,
            };
            self.next();
            let rhs = self.parse_unary(depth + 1)?;
            lhs = Expr::Binary {
                op,
                left: Box::new(lhs),
                right: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::DataviewParse("expression too deep".into()));
        }
        if matches!(self.peek(), Some(Token::Bang)) || self.peek_keyword("NOT") {
            self.next();
            return Ok(Expr::UnaryNot(Box::new(self.parse_unary(depth + 1)?)));
        }
        if matches!(self.peek(), Some(Token::Minus)) {
            self.next();
            return Ok(Expr::UnaryNeg(Box::new(self.parse_unary(depth + 1)?)));
        }
        self.parse_primary(depth + 1)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, VaultError> {
        if depth > MAX_EXPR_DEPTH {
            return Err(VaultError::DataviewParse("expression too deep".into()));
        }
        match self.next() {
            Some(Token::Int(i)) => Ok(Expr::Literal(YamlValue::Int(i))),
            Some(Token::Float(f)) => Ok(Expr::Literal(YamlValue::Float(f))),
            Some(Token::String(s)) => Ok(Expr::Literal(YamlValue::String(s))),
            Some(Token::Tag(t)) => Ok(Expr::Literal(YamlValue::String(format!("#{t}")))),
            Some(Token::Wikilink(w)) => Ok(Expr::Literal(YamlValue::String(w))),
            Some(Token::Ident(id)) => {
                if id.eq_ignore_ascii_case("true") {
                    return Ok(Expr::Literal(YamlValue::Bool(true)));
                }
                if id.eq_ignore_ascii_case("false") {
                    return Ok(Expr::Literal(YamlValue::Bool(false)));
                }
                if id.eq_ignore_ascii_case("null") {
                    return Ok(Expr::Literal(YamlValue::Null));
                }
                // Function call: `func(arg1, arg2)`
                if matches!(self.peek(), Some(Token::LParen)) {
                    self.next();
                    let mut args = Vec::new();
                    if !matches!(self.peek(), Some(Token::RParen)) {
                        loop {
                            args.push(self.parse_expr(depth + 1)?);
                            if matches!(self.peek(), Some(Token::Comma)) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    if !matches!(self.next(), Some(Token::RParen)) {
                        return Err(VaultError::DataviewParse(format!(
                            "expected ')' in call to {id}"
                        )));
                    }
                    return Ok(Expr::Call { name: id, args });
                }
                Ok(Expr::Field(id))
            }
            Some(Token::LParen) => {
                let inner = self.parse_expr(depth + 1)?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err(VaultError::DataviewParse("expected ')'".into()));
                }
                Ok(inner)
            }
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                if !matches!(self.peek(), Some(Token::RBracket)) {
                    loop {
                        items.push(self.parse_expr(depth + 1)?);
                        if matches!(self.peek(), Some(Token::Comma)) {
                            self.next();
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.next(), Some(Token::RBracket)) {
                    return Err(VaultError::DataviewParse("expected ']'".into()));
                }
                Ok(Expr::List(items))
            }
            other => Err(VaultError::DataviewParse(format!(
                "expected expression, found {other:?}"
            ))),
        }
    }
}

fn expr_default_header(expr: &Expr) -> String {
    match expr {
        Expr::Field(name) => name.clone(),
        Expr::Call { name, .. } => name.clone(),
        Expr::Literal(v) => v.display_string(),
        _ => "expr".to_string(),
    }
}
