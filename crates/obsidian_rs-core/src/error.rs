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
}
