//! Reads a copy of Engine DJ's `m.db`. The file is untrusted: only real tables are read, columns
//! are looked up first, and rows and text lengths are capped.

use crate::engine_snapshot::Snapshot;
use crate::error::ImportError;
use crate::import_model::ImportReport;
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};
use std::path::Path;

/// The described versions are 3.0.1 and 3.0.2. Older ones are read when they have the columns.
const NEWEST_MAJOR: i64 = 3;
/// SQLite refuses to build a longer value or row.
const MAX_VALUE_BYTES: i32 = 16 << 20;
pub const MAX_TEXT_BYTES: usize = 64 << 10;

pub struct Table {
    pub name: &'static str,
    pub required: &'static [&'static str],
}

pub struct EngineDatabase {
    /// Before the snapshot, so it is closed before its file is deleted.
    connection: Connection,
    /// Identifies this database in playlists.
    pub uuid: String,
    _snapshot: Snapshot,
}

impl EngineDatabase {
    pub fn open(path: &Path) -> Result<Self, ImportError> {
        let mut database = Self::open_unversioned(path)?;
        database.uuid = database.check_version()?;
        Ok(database)
    }

    /// For the history database, whose version table is not described; its readers name every
    /// column they need.
    pub fn open_unversioned(path: &Path) -> Result<Self, ImportError> {
        let snapshot = Snapshot::take(path).map_err(|source| ImportError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        // Writable, because SQLite may have to recover the copied log.
        let connection =
            Connection::open_with_flags(snapshot.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)?;
        connection.execute_batch(
            "PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON; PRAGMA query_only = ON;",
        )?;
        Ok(Self {
            connection,
            uuid: String::new(),
            _snapshot: snapshot,
        })
    }

    /// The database's own id, once its version is known to be readable.
    fn check_version(&self) -> Result<String, ImportError> {
        let table = Table {
            name: "Information",
            required: &["id", "uuid", "schemaVersionMajor", "schemaVersionMinor"],
        };
        let mut found = None;
        let columns = ["schemaVersionMajor", "schemaVersionMinor", "uuid"];
        self.read(&table, &columns, 1, |row| {
            found = Some((integer(row, 0), integer(row, 1), text(row, 2)));
        })?
        .into_result()?;
        let (major, minor, uuid) = found.ok_or_else(|| unsupported("no version number"))?;
        match (major, minor) {
            (Some(2..=NEWEST_MAJOR), _) => Ok(uuid.ok().flatten().unwrap_or_default()),
            (Some(major), minor) => Err(unsupported(&format!(
                "Engine DJ database {major}.{}",
                minor.unwrap_or_default()
            ))),
            _ => Err(unsupported("no version number")),
        }
    }

    /// Calls `each` for up to `limit` rows in `id` order. A wanted column that is neither required
    /// nor there reads as NULL. Fails only when the table does not have the required columns.
    pub fn read(
        &self,
        table: &Table,
        wanted: &[&str],
        limit: usize,
        mut each: impl FnMut(&Row<'_>),
    ) -> Result<ReadEnd, ImportError> {
        let present = self.columns(table.name)?;
        // SQL names ignore case, and descriptions spell `Historylist` both ways.
        let has = |name: &str| present.iter().any(|c| c.eq_ignore_ascii_case(name));
        if let Some(missing) = table.required.iter().find(|c| !has(c)) {
            let what = format!("the Engine DJ database has no {}.{missing}", table.name);
            return Err(unsupported(&what));
        }
        let columns: Vec<&str> = wanted
            .iter()
            .map(|c| if has(c) { *c } else { "NULL" })
            .collect();
        // Names come from constants in this crate, never from the file.
        let sql = format!(
            "SELECT {} FROM main.{} ORDER BY id LIMIT {}",
            columns.join(", "),
            table.name,
            limit.saturating_add(1)
        );
        Ok(match self.step_rows(&sql, limit, &mut each) {
            Ok(false) => ReadEnd::Complete,
            Ok(true) => ReadEnd::TooMany(limit),
            Err(e) => ReadEnd::Damaged(e),
        })
    }

    /// True when there are more than `limit` rows.
    fn step_rows(
        &self,
        sql: &str,
        limit: usize,
        each: &mut dyn FnMut(&Row<'_>),
    ) -> rusqlite::Result<bool> {
        let mut statement = self.connection.prepare(sql)?;
        let mut rows = statement.query([])?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            if count == limit {
                return Ok(true);
            }
            each(row);
            count += 1;
        }
        Ok(false)
    }

    /// Rows of `table`, 0 when it does not exist.
    pub fn count_rows(&self, table: &str) -> i64 {
        match self.columns(table) {
            Ok(present) if !present.is_empty() => self.count(table, "true"),
            _ => 0,
        }
    }

    /// Rows of `table` where one of `columns` holds something; 0 when none of them exists.
    pub fn count_filled(&self, table: &str, columns: &[&str]) -> i64 {
        let present = self.columns(table).unwrap_or_default();
        let filled: Vec<String> = columns
            .iter()
            .filter(|c| present.iter().any(|p| p == *c))
            .map(|c| format!("length({c}) > 0"))
            .collect();
        if filled.is_empty() {
            return 0;
        }
        self.count(table, &filled.join(" OR "))
    }

    /// Only for messages, so a damaged table counts as empty.
    fn count(&self, table: &str, condition: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM main.{table} WHERE {condition}");
        let count = self.connection.query_row(&sql, [], |row| row.get(0));
        count.unwrap_or(0)
    }

    /// Stored columns of an ordinary table. Views, virtual tables and computed columns are left
    /// out: they could run any query the file's author wrote.
    fn columns(&self, table: &str) -> rusqlite::Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT c.name FROM main.sqlite_master t, pragma_table_info(t.name, 'main') c
             WHERE t.type = 'table' AND t.name = ?1 COLLATE NOCASE AND t.sql LIKE 'CREATE TABLE%'",
        )?;
        let names = statement.query_map([table], |row| row.get(0))?;
        names.collect()
    }
}

/// How reading a table ended; the rows before the end were used.
pub enum ReadEnd {
    Complete,
    TooMany(usize),
    Damaged(rusqlite::Error),
}

impl ReadEnd {
    pub fn note(self, table: &str, report: &mut ImportReport) {
        let what = match self {
            Self::Complete => return,
            Self::TooMany(limit) => format!("only the first {limit} rows of {table} were read"),
            Self::Damaged(e) => format!("table {table} is damaged, the rest was skipped: {e}"),
        };
        report.errors += 1;
        report.note(what);
    }

    fn into_result(self) -> rusqlite::Result<()> {
        match self {
            Self::Damaged(e) => Err(e),
            _ => Ok(()),
        }
    }
}

fn unsupported(what: &str) -> ImportError {
    ImportError::Unsupported {
        what: what.to_owned(),
    }
}

pub fn integer(row: &Row<'_>, column: usize) -> Option<i64> {
    match row.get_ref(column).ok()? {
        ValueRef::Integer(value) => Some(value),
        _ => None,
    }
}

/// An integer or a finite real.
pub fn number(row: &Row<'_>, column: usize) -> Option<f64> {
    match row.get_ref(column).ok()? {
        ValueRef::Integer(value) => Some(value as f64),
        ValueRef::Real(value) => Some(value).filter(|v| v.is_finite()),
        _ => None,
    }
}

/// The value is not text, too long, or not UTF-8.
#[derive(Debug)]
pub struct BadText;

/// `None` for NULL.
pub fn text(row: &Row<'_>, column: usize) -> Result<Option<String>, BadText> {
    match row.get_ref(column).map_err(|_| BadText)? {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) if bytes.len() <= MAX_TEXT_BYTES => {
            let text = std::str::from_utf8(bytes).map_err(|_| BadText)?;
            Ok(Some(text.to_owned()))
        }
        _ => Err(BadText),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_over_the_limit_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.db");
        let sql = "CREATE TABLE Information (id INTEGER PRIMARY KEY, uuid TEXT,
                       schemaVersionMajor INTEGER, schemaVersionMinor INTEGER);
                   INSERT INTO Information VALUES (1, 'a', 3, 0), (2, 'b', 3, 0), (3, 'c', 3, 0);";
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let database = EngineDatabase::open(&path).unwrap();
        let table = Table {
            name: "Information",
            required: &["id"],
        };
        let read = |limit| {
            let mut rows = 0;
            let mut report = ImportReport::default();
            let end = database.read(&table, &["id"], limit, |_| rows += 1);
            end.unwrap().note(table.name, &mut report);
            (rows, report.errors)
        };
        assert_eq!((read(2), read(3)), ((2, 1), (3, 0)));
    }
}
