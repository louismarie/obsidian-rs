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
pub enum QueryClause {
    Where(Expr),
    Flatten { expr: Expr, alias: String },
    GroupBy { expr: Expr, alias: String },
    Sort(Vec<SortKey>),
    Limit(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataviewQuery {
    pub mode: QueryMode,
    pub from: Option<SourceExpr>,
    pub where_clause: Option<Expr>,
    pub sort: Vec<SortKey>,
    pub limit: Option<usize>,
    pub clauses: Vec<QueryClause>,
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

#[derive(Clone)]
struct PipelineRow<'a> {
    note: Option<&'a Note>,
    task: Option<&'a Task>,
    bindings: BTreeMap<String, YamlValue>,
    group_key: Option<YamlValue>,
    group_rows: Vec<PipelineRow<'a>>,
}

impl<'a> PipelineRow<'a> {
    fn from_note(note: &'a Note) -> Self {
        Self {
            note: Some(note),
            task: None,
            bindings: BTreeMap::new(),
            group_key: None,
            group_rows: Vec::new(),
        }
    }

    fn from_task(note: &'a Note, task: &'a Task) -> Self {
        Self {
            note: Some(note),
            task: Some(task),
            bindings: BTreeMap::new(),
            group_key: None,
            group_rows: Vec::new(),
        }
    }

    fn id_value(&self) -> YamlValue {
        if let Some(key) = &self.group_key {
            return key.clone();
        }
        if let Some(note) = self.note {
            return YamlValue::String(note.path.clone());
        }
        YamlValue::Null
    }

    fn tiebreak_key(&self) -> (String, usize) {
        if let Some(task) = self.task {
            return (task.path.clone(), task.line);
        }
        if let Some(note) = self.note {
            return (note.path.clone(), 0);
        }
        if let Some(key) = &self.group_key {
            return (key.display_string(), 0);
        }
        (String::new(), 0)
    }
}

pub fn eval_dataview_query(
    notes: &BTreeMap<String, Note>,
    graph: &VaultGraph,
    query: &DataviewQuery,
) -> Result<DataviewResult, VaultError> {
    // 1. Filter notes by FROM
    let matching_notes: Vec<&Note> = notes
        .values()
        .filter(|note| match &query.from {
            Some(src) => eval_source(src, note, notes, graph),
            None => true,
        })
        .collect();

    // 2. Seed initial pipeline rows
    let mut rows: Vec<PipelineRow<'_>> = match &query.mode {
        QueryMode::Task => {
            let mut task_rows = Vec::new();
            for note in matching_notes {
                for task in &note.tasks {
                    task_rows.push(PipelineRow::from_task(note, task));
                }
            }
            task_rows
        }
        QueryMode::List { .. } | QueryMode::Table { .. } => matching_notes
            .into_iter()
            .map(PipelineRow::from_note)
            .collect(),
    };

    // Collect TABLE column aliases so `SORT total DESC` can reference `AS total` cleanly
    let mut column_aliases: BTreeMap<String, &Expr> = BTreeMap::new();
    if let QueryMode::Table { columns, .. } = &query.mode {
        for col in columns {
            // Only register aliases whose expression isn't a direct self-reference to the same field name
            let is_self =
                matches!(&col.expr, Expr::Field(f) if f.eq_ignore_ascii_case(&col.header));
            if !is_self {
                column_aliases.insert(col.header.to_lowercase(), &col.expr);
            }
        }
    }

    // 3. Execute clauses in pipeline order (WHERE / FLATTEN / GROUP BY / SORT / LIMIT)
    let mut grouped_header: Option<String> = None;
    for clause in &query.clauses {
        match clause {
            QueryClause::Where(cond) => {
                rows.retain(|row| {
                    is_truthy(&eval_expr(
                        cond,
                        &EvalContext {
                            row,
                            graph,
                            aliases: &column_aliases,
                            alias_depth: 0,
                        },
                    ))
                });
            }
            QueryClause::Flatten { expr, alias } => {
                let mut expanded = Vec::with_capacity(rows.len());
                for row in rows {
                    let val = eval_expr(
                        expr,
                        &EvalContext {
                            row: &row,
                            graph,
                            aliases: &column_aliases,
                            alias_depth: 0,
                        },
                    );
                    match val {
                        YamlValue::List(items) => {
                            for item in items {
                                let mut cloned = row.clone();
                                cloned.bindings.insert(alias.clone(), item);
                                expanded.push(cloned);
                            }
                        }
                        other => {
                            let mut cloned = row.clone();
                            cloned.bindings.insert(alias.clone(), other);
                            expanded.push(cloned);
                        }
                    }
                }
                rows = expanded;
            }
            QueryClause::GroupBy { expr, alias } => {
                grouped_header = Some(alias.clone());
                let mut groups: Vec<(YamlValue, Vec<PipelineRow<'_>>)> = Vec::new();
                for row in rows {
                    let key_val = eval_expr(
                        expr,
                        &EvalContext {
                            row: &row,
                            graph,
                            aliases: &column_aliases,
                            alias_depth: 0,
                        },
                    );
                    if let Some((_, bucket)) =
                        groups.iter_mut().find(|(k, _)| values_equal(k, &key_val))
                    {
                        bucket.push(row);
                    } else {
                        groups.push((key_val, vec![row]));
                    }
                }
                // Deterministic default sort by group key ascending
                groups.sort_by(|(ka, _), (kb, _)| compare_values(ka, kb));

                rows = groups
                    .into_iter()
                    .map(|(key_val, member_rows)| {
                        let mut bindings = BTreeMap::new();
                        bindings.insert("key".to_string(), key_val.clone());
                        bindings.insert(alias.clone(), key_val.clone());
                        PipelineRow {
                            note: None,
                            task: None,
                            bindings,
                            group_key: Some(key_val),
                            group_rows: member_rows,
                        }
                    })
                    .collect();
            }
            QueryClause::Sort(sort_keys) => {
                sort_pipeline_rows(&mut rows, sort_keys, graph, &column_aliases);
            }
            QueryClause::Limit(limit) => {
                rows.truncate(*limit);
            }
        }
    }

    // 4. Project output according to query mode
    match &query.mode {
        QueryMode::Task => {
            let mut tasks = Vec::new();
            for row in rows {
                if let Some(t) = row.task {
                    tasks.push(t.clone());
                } else if !row.group_rows.is_empty() {
                    for member in row.group_rows {
                        if let Some(t) = member.task {
                            tasks.push(t.clone());
                        }
                    }
                }
            }
            Ok(DataviewResult::Task { tasks })
        }

        QueryMode::List { expr } => {
            let items = rows
                .iter()
                .map(|row| {
                    let value = expr.as_ref().map(|e| {
                        eval_expr(
                            e,
                            &EvalContext {
                                row,
                                graph,
                                aliases: &column_aliases,
                                alias_depth: 0,
                            },
                        )
                    });
                    DataviewListItem {
                        file: row.id_value().display_string(),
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
            let mut headers = Vec::new();
            if !without_id {
                headers.push(grouped_header.unwrap_or_else(|| "File".to_string()));
            }
            for col in columns {
                headers.push(col.header.clone());
            }

            let mut out_rows = Vec::with_capacity(rows.len());
            for row in &rows {
                let ctx = EvalContext {
                    row,
                    graph,
                    aliases: &column_aliases,
                    alias_depth: 0,
                };
                let mut out_row = Vec::with_capacity(headers.len());
                if !without_id {
                    out_row.push(row.id_value());
                }
                for col in columns {
                    out_row.push(eval_expr(&col.expr, &ctx));
                }
                out_rows.push(out_row);
            }

            Ok(DataviewResult::Table {
                headers,
                rows: out_rows,
            })
        }
    }
}

fn sort_pipeline_rows(
    rows: &mut [PipelineRow<'_>],
    sort_keys: &[SortKey],
    graph: &VaultGraph,
    aliases: &BTreeMap<String, &Expr>,
) {
    if sort_keys.is_empty() {
        return;
    }
    rows.sort_by(|a, b| {
        let ca = EvalContext {
            row: a,
            graph,
            aliases,
            alias_depth: 0,
        };
        let cb = EvalContext {
            row: b,
            graph,
            aliases,
            alias_depth: 0,
        };
        for key in sort_keys {
            let va = eval_expr(&key.expr, &ca);
            let vb = eval_expr(&key.expr, &cb);
            let ord = compare_values(&va, &vb);
            let ord = if key.descending { ord.reverse() } else { ord };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.tiebreak_key().cmp(&b.tiebreak_key())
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

struct EvalContext<'a> {
    row: &'a PipelineRow<'a>,
    graph: &'a VaultGraph,
    aliases: &'a BTreeMap<String, &'a Expr>,
    alias_depth: usize,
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
    let row = ctx.row;
    let graph = ctx.graph;

    // 1. Check `rows` / `rows.<field>` for GROUP BY aggregated rows
    if lower == "rows" {
        return YamlValue::List(row.group_rows.iter().map(PipelineRow::id_value).collect());
    }
    if let Some(sub) = lower.strip_prefix("rows.") {
        // Preserve original casing of `sub` for map lookups
        let orig_sub = name.get(5..).unwrap_or(sub);
        let vals = row
            .group_rows
            .iter()
            .map(|member| {
                resolve_field(
                    orig_sub,
                    &EvalContext {
                        row: member,
                        graph,
                        aliases: ctx.aliases,
                        alias_depth: ctx.alias_depth,
                    },
                )
            })
            .collect();
        return YamlValue::List(vals);
    }

    // 2. Check FLATTEN / GROUP BY row bindings first
    if let Some(v) = crate::parser::lookup_map_path(&row.bindings, name) {
        return v.clone();
    }

    // 2b. Fallback to TABLE column alias (e.g. `TABLE length(rows) AS n ... SORT n DESC`)
    if row.note.is_none() && ctx.alias_depth < 4 {
        if let Some(alias_expr) = ctx.aliases.get(&lower) {
            return eval_expr(
                alias_expr,
                &EvalContext {
                    row,
                    graph,
                    aliases: ctx.aliases,
                    alias_depth: ctx.alias_depth + 1,
                },
            );
        }
    }

    // 3. Check date sub-properties like `created.year`, `created.month`, `created.day`
    if let Some((base, suffix)) = name.rsplit_once('.') {
        if matches!(suffix.to_lowercase().as_str(), "year" | "month" | "day") {
            let base_val = resolve_field(base, ctx);
            if let Some((y, m, d)) = parse_iso_date_parts(&base_val.display_string()) {
                return match suffix.to_lowercase().as_str() {
                    "year" => YamlValue::Int(i64::from(y)),
                    "month" => YamlValue::Int(i64::from(m)),
                    "day" => YamlValue::Int(i64::from(d)),
                    _ => YamlValue::Null,
                };
            }
        }
    }

    // 4. Task-specific fields take priority in TASK queries
    if let Some(task) = row.task {
        match lower.as_str() {
            "completed" | "checked" | "fullycompleted" => return YamlValue::Bool(task.completed),
            "text" => return YamlValue::String(task.text.clone()),
            "status" => return YamlValue::String(task.status_char.to_string()),
            "line" => return YamlValue::Int(task.line as i64),
            "path" => return YamlValue::String(task.path.clone()),
            "due" => {
                if let Some(d) = &task.due {
                    return YamlValue::String(d.clone());
                }
            }
            "scheduled" => {
                if let Some(d) = &task.scheduled {
                    return YamlValue::String(d.clone());
                }
            }
            "start" => {
                if let Some(d) = &task.start {
                    return YamlValue::String(d.clone());
                }
            }
            "created" => {
                if let Some(d) = &task.created {
                    return YamlValue::String(d.clone());
                }
            }
            "completion" => {
                if let Some(d) = &task.completion {
                    return YamlValue::String(d.clone());
                }
            }
            "cancelled" => {
                if let Some(d) = &task.cancelled {
                    return YamlValue::String(d.clone());
                }
            }
            "priority" => {
                if let Some(p) = &task.priority {
                    return YamlValue::String(p.clone());
                }
            }
            "recurrence" => {
                if let Some(r) = &task.recurrence {
                    return YamlValue::String(r.clone());
                }
            }
            "tags" => {
                return YamlValue::List(
                    task.tags
                        .iter()
                        .map(|t| YamlValue::String(t.clone()))
                        .collect(),
                );
            }
            _ => {}
        }
        if let Some(v) = crate::parser::lookup_map_path(&task.inline_fields, name) {
            return v.clone();
        }
    }

    let Some(note) = row.note else {
        return YamlValue::Null;
    };

    // 5. Built-in `file.*` metadata fields
    if let Some(sub) = lower.strip_prefix("file.") {
        return match sub {
            "name" | "title" => YamlValue::String(note.name.clone()),
            "path" => YamlValue::String(note.path.clone()),
            "ext" => YamlValue::String("md".to_string()),
            "link" => YamlValue::String(format!("[[{}|{}]]", note.path, note.name)),
            "folder" => YamlValue::String(note.folder.clone()),
            "size" => YamlValue::Int(note.size_bytes as i64),
            "mtime" => format_mtime_iso(note),
            "mday" => format_mday_iso(note),
            "ctime" => note
                .get_property("created")
                .cloned()
                .unwrap_or_else(|| format_mtime_iso(note)),
            "cday" => note
                .get_property("created")
                .map(|v| normalize_date_value(&v.display_string()))
                .unwrap_or_else(|| format_mday_iso(note)),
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

    if let Some(prop) = note.get_property(name) {
        return prop.clone();
    }

    if ctx.alias_depth < 4 {
        if let Some(alias_expr) = ctx.aliases.get(&lower) {
            return eval_expr(
                alias_expr,
                &EvalContext {
                    row,
                    graph,
                    aliases: ctx.aliases,
                    alias_depth: ctx.alias_depth + 1,
                },
            );
        }
    }

    YamlValue::Null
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
        "date" => match evaled.first() {
            Some(v) => normalize_date_value(&v.display_string()),
            None => YamlValue::Null,
        },
        "string" => evaled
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
        "choice" => match (evaled.first(), evaled.get(1), evaled.get(2)) {
            (Some(cond), Some(t), Some(f)) => {
                if is_truthy(cond) {
                    t.clone()
                } else {
                    f.clone()
                }
            }
            _ => YamlValue::Null,
        },
        "link" => match (evaled.first(), evaled.get(1)) {
            (Some(YamlValue::Null), _) | (None, _) => YamlValue::Null,
            (Some(target), Some(display)) if !matches!(display, YamlValue::Null) => {
                let t = target.display_string();
                let d = display.display_string();
                if t.is_empty() {
                    YamlValue::Null
                } else if d.is_empty() {
                    YamlValue::String(format!("[[{t}]]"))
                } else {
                    YamlValue::String(format!("[[{t}|{d}]]"))
                }
            }
            (Some(target), _) => {
                let t = target.display_string();
                if t.is_empty() {
                    YamlValue::Null
                } else {
                    YamlValue::String(format!("[[{t}]]"))
                }
            }
        },
        "sum" => {
            let items = flatten_func_args(&evaled);
            let mut all_int = true;
            let mut int_sum = 0i64;
            let mut float_sum = 0.0f64;
            let mut count = 0usize;
            for item in items {
                match item {
                    YamlValue::Int(i) => {
                        int_sum = int_sum.saturating_add(i);
                        float_sum += i as f64;
                        count += 1;
                    }
                    YamlValue::Float(f) if f.is_finite() => {
                        all_int = false;
                        float_sum += f;
                        count += 1;
                    }
                    _ => {}
                }
            }
            if count == 0 {
                YamlValue::Int(0)
            } else if all_int {
                YamlValue::Int(int_sum)
            } else {
                YamlValue::Float(float_sum)
            }
        }
        "min" => {
            let mut items: Vec<YamlValue> = flatten_func_args(&evaled)
                .into_iter()
                .filter(|v| !matches!(v, YamlValue::Null))
                .collect();
            items.sort_by(compare_values);
            items.into_iter().next().unwrap_or(YamlValue::Null)
        }
        "max" => {
            let mut items: Vec<YamlValue> = flatten_func_args(&evaled)
                .into_iter()
                .filter(|v| !matches!(v, YamlValue::Null))
                .collect();
            items.sort_by(compare_values);
            items.into_iter().last().unwrap_or(YamlValue::Null)
        }
        "avg" => {
            let items = flatten_func_args(&evaled);
            let mut sum = 0.0f64;
            let mut count = 0usize;
            for item in items {
                if let Some(f) = item.as_f64() {
                    if f.is_finite() {
                        sum += f;
                        count += 1;
                    }
                }
            }
            if count == 0 {
                YamlValue::Null
            } else {
                let avg = sum / count as f64;
                if avg.fract() == 0.0 {
                    YamlValue::Int(avg as i64)
                } else {
                    YamlValue::Float(avg)
                }
            }
        }
        "round" => match (
            evaled.first().and_then(YamlValue::as_f64),
            evaled.get(1).and_then(YamlValue::as_i64),
        ) {
            (Some(v), Some(digits)) if digits > 0 => {
                let factor = 10f64.powi(digits.min(10) as i32);
                YamlValue::Float((v * factor).round() / factor)
            }
            (Some(v), _) => YamlValue::Int(v.round() as i64),
            _ => YamlValue::Null,
        },
        "join" => {
            let sep = evaled
                .get(1)
                .map(YamlValue::display_string)
                .unwrap_or_else(|| ", ".to_string());
            match evaled.first() {
                Some(YamlValue::List(items)) => YamlValue::String(
                    items
                        .iter()
                        .map(YamlValue::display_string)
                        .collect::<Vec<_>>()
                        .join(&sep),
                ),
                Some(v) => YamlValue::String(v.display_string()),
                None => YamlValue::String(String::new()),
            }
        }
        "unique" => match evaled.first() {
            Some(YamlValue::List(items)) => {
                let mut out = Vec::new();
                for item in items {
                    if !out.iter().any(|existing| values_equal(existing, item)) {
                        out.push(item.clone());
                    }
                }
                YamlValue::List(out)
            }
            Some(v) => YamlValue::List(vec![v.clone()]),
            None => YamlValue::List(Vec::new()),
        },
        "nonnull" => match evaled.first() {
            Some(YamlValue::List(items)) => YamlValue::List(
                items
                    .iter()
                    .filter(|v| !matches!(v, YamlValue::Null))
                    .cloned()
                    .collect(),
            ),
            Some(YamlValue::Null) | None => YamlValue::List(Vec::new()),
            Some(v) => YamlValue::List(vec![v.clone()]),
        },
        "sort" => match evaled.first() {
            Some(YamlValue::List(items)) => {
                let mut sorted = items.clone();
                sorted.sort_by(compare_values);
                YamlValue::List(sorted)
            }
            Some(v) => v.clone(),
            None => YamlValue::Null,
        },
        "flat" => YamlValue::List(flatten_func_args(&evaled)),
        _ => YamlValue::Null,
    }
}

fn flatten_func_args(args: &[YamlValue]) -> Vec<YamlValue> {
    let mut out = Vec::new();
    for arg in args {
        match arg {
            YamlValue::List(items) => out.extend(items.iter().cloned()),
            other => out.push(other.clone()),
        }
    }
    out
}

fn normalize_date_value(raw: &str) -> YamlValue {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return YamlValue::Null;
    }
    if trimmed.eq_ignore_ascii_case("today") || trimmed.eq_ignore_ascii_case("now") {
        // Compute current UTC date YYYY-MM-DD from SystemTime without external deps
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (y, m, d) = unix_days_to_ymd((secs / 86_400) as i64);
        return YamlValue::String(format!("{y:04}-{m:02}-{d:02}"));
    }
    if let Some((y, m, d)) = parse_iso_date_parts(trimmed) {
        YamlValue::String(format!("{y:04}-{m:02}-{d:02}"))
    } else {
        YamlValue::Null
    }
}

fn parse_iso_date_parts(s: &str) -> Option<(i32, u32, u32)> {
    let date_part = s.split(['T', ' ']).next()?.trim();
    let mut parts = date_part.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

fn format_mtime_iso(note: &Note) -> YamlValue {
    if note.mtime_ns > 0 {
        let secs = note.mtime_ns / 1_000_000_000;
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let hh = rem / 3600;
        let mm = (rem % 3600) / 60;
        let ss = rem % 60;
        let (y, m, d) = unix_days_to_ymd(days);
        return YamlValue::String(format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z"));
    }
    note.get_property("mtime")
        .cloned()
        .unwrap_or(YamlValue::Null)
}

fn format_mday_iso(note: &Note) -> YamlValue {
    if note.mtime_ns > 0 {
        let secs = note.mtime_ns / 1_000_000_000;
        let days = secs.div_euclid(86_400);
        let (y, m, d) = unix_days_to_ymd(days);
        return YamlValue::String(format!("{y:04}-{m:02}-{d:02}"));
    }
    note.get_property("mtime")
        .map(|v| normalize_date_value(&v.display_string()))
        .unwrap_or(YamlValue::Null)
}

fn unix_days_to_ymd(days_since_epoch: i64) -> (i32, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m as u32, d as u32)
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
            ('&', Some('&')) => {
                tokens.push(Token::Ident("AND".to_string()));
                i += 2;
                continue;
            }
            ('|', Some('|')) => {
                tokens.push(Token::Ident("OR".to_string()));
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
            || self.peek_keyword("FLATTEN")
            || self.peek_keyword("GROUP")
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
        let mut clauses = Vec::new();

        while self.peek().is_some() {
            if self.consume_keyword("FROM") {
                from = Some(self.parse_source_or(0)?);
            } else if self.consume_keyword("WHERE") {
                let cond = self.parse_expr(0)?;
                clauses.push(QueryClause::Where(cond.clone()));
                where_clause = Some(match where_clause {
                    None => cond,
                    Some(prev) => Expr::Binary {
                        op: BinOp::And,
                        left: Box::new(prev),
                        right: Box::new(cond),
                    },
                });
            } else if self.consume_keyword("FLATTEN") {
                let expr = self.parse_expr(0)?;
                let default_alias = expr_default_header(&expr);
                let alias = if self.consume_keyword("AS") {
                    match self.next() {
                        Some(Token::String(s)) | Some(Token::Ident(s)) => s,
                        _ => {
                            return Err(VaultError::DataviewParse(
                                "expected alias after FLATTEN ... AS".into(),
                            ))
                        }
                    }
                } else {
                    default_alias
                };
                clauses.push(QueryClause::Flatten { expr, alias });
            } else if self.consume_keyword("GROUP") {
                if !self.consume_keyword("BY") {
                    return Err(VaultError::DataviewParse("expected BY after GROUP".into()));
                }
                let expr = self.parse_expr(0)?;
                let default_alias = expr_default_header(&expr);
                let alias = if self.consume_keyword("AS") {
                    match self.next() {
                        Some(Token::String(s)) | Some(Token::Ident(s)) => s,
                        _ => {
                            return Err(VaultError::DataviewParse(
                                "expected alias after GROUP BY ... AS".into(),
                            ))
                        }
                    }
                } else {
                    default_alias
                };
                clauses.push(QueryClause::GroupBy { expr, alias });
            } else if self.consume_keyword("SORT") {
                let mut sort_keys = Vec::new();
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
                    let sk = SortKey { expr, descending };
                    sort.push(sk.clone());
                    sort_keys.push(sk);
                    if matches!(self.peek(), Some(Token::Comma)) {
                        self.next();
                    } else {
                        break;
                    }
                }
                clauses.push(QueryClause::Sort(sort_keys));
            } else if self.consume_keyword("LIMIT") {
                match self.next() {
                    Some(Token::Int(n)) if n >= 0 => {
                        let lim = n as usize;
                        limit = Some(lim);
                        clauses.push(QueryClause::Limit(lim));
                    }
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
            clauses,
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
        while self.consume_keyword("AND") || matches!(self.peek(), Some(Token::Minus)) {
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
