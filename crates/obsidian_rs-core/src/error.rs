use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid vault directory: {0}")]
    InvalidVaultDir(PathBuf),

    #[error("search query parse error: {0}")]
    SearchParse(String),

    #[error("dataview query parse error: {0}")]
    DataviewParse(String),

    #[error("dataview evaluation error: {0}")]
    DataviewEval(String),

    #[error("SQLite store error: {0}")]
    Store(String),

    #[error("JSON Canvas parse error: {0}")]
    CanvasParse(String),

    #[error("JSON Canvas validation error: {0}")]
    CanvasValidation(String),

    #[error("rename error: {0}")]
    Rename(String),

    #[error("HTTP server error: {0}")]
    Server(String),

    #[error("publish error: {0}")]
    Publish(String),

    #[error("template / daily note error: {0}")]
    Template(String),

    #[error("invalid path: {0}")]
    InvalidPath(String),

    #[error("base specification parse error: {0}")]
    BaseParse(String),

    #[error("base evaluation error: {0}")]
    BaseEval(String),

    #[error("cyclic formula reference in .base specification: {}", .0.join(" -> "))]
    BaseFormulaCycle(Vec<String>),

    #[error("filesystem watcher error: {0}")]
    Watch(String),

    #[error("3-way merge error: {0}")]
    Merge(String),

    #[error("encrypted snapshot error: {0}")]
    Snapshot(String),

    #[error("vault refactor error: {0}")]
    Refactor(String),

    #[error("interop import/export error: {0}")]
    Interop(String),

    #[error("obsidian:// URI parse error: {0}")]
    UriParse(String),

    #[error("obsidian:// URI security policy rejected request: {0}")]
    UriSecurity(String),

    #[error("flashcard error: {0}")]
    Flashcard(String),

    #[error("multi-vault federation error: {0}")]
    Federation(String),

    #[error("vault schema lint error: {0}")]
    Lint(String),

    #[error("CRDT sync merge error: {0}")]
    Crdt(String),

    #[error("book export error: {0}")]
    BookExport(String),

    #[error("link auto-fixer error: {0}")]
    FixLinks(String),

    #[error("LSP server error: {0}")]
    Lsp(String),

    #[error("incremental backup error: {0}")]
    Backup(String),

    #[error("semantic search error: {0}")]
    Semantic(String),

    #[error("web clipper error: {0}")]
    Clip(String),

    #[error("Merkle sync pack error: {0}")]
    SyncPack(String),

    #[error("vault integrity audit error: {0}")]
    Audit(String),

    #[error("diagram render error: {0}")]
    Diagram(String),
}
