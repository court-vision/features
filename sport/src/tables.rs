//! A sport's tables, and the same rows from files: each row as one JSON object, so that one set of structs
//! reads both.

use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::de::DeserializeOwned;
use tokio_postgres::Client;

#[derive(Debug)]
pub enum LoadError {
    Database(tokio_postgres::Error),
    /// A row that isn't what the tables' schema says.
    Row(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            // "db error" alone says nothing: what Postgres answered is its source
            LoadError::Database(e) => match e.as_db_error() {
                Some(said) => write!(f, "{}", said.message()),
                None => write!(f, "{e}"),
            },
            LoadError::Row(why) => write!(f, "{why}"),
        }
    }
}

impl From<tokio_postgres::Error> for LoadError {
    fn from(e: tokio_postgres::Error) -> Self {
        LoadError::Database(e)
    }
}

/// What a query answers.
pub async fn rows<T: DeserializeOwned>(client: &Client, what: &str) -> Result<Vec<T>, LoadError> {
    let sql = format!("SELECT row_to_json(t)::text FROM ({what}) t");
    let read = |row: tokio_postgres::Row| {
        let text: &str = row.get(0);
        serde_json::from_str(text).map_err(|e| LoadError::Row(format!("{e} in a row of: {what}")))
    };
    client
        .query(&sql, &[])
        .await?
        .into_iter()
        .map(read)
        .collect()
}

/// The rows of `<dir>/<table>.jsonl.gz`, one to a line: what a fit reads.
pub fn file<T: DeserializeOwned>(dir: &Path, table: &str) -> Result<Vec<T>, String> {
    let path = dir.join(format!("{table}.jsonl.gz"));
    let file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    BufReader::new(flate2::read::GzDecoder::new(file))
        .lines()
        .map(|line| {
            serde_json::from_str(&line.map_err(|e| e.to_string())?)
                .map_err(|e| format!("{table}: {e}"))
        })
        .collect()
}
