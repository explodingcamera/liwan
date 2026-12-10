use crate::utils::hash::db_name;
use jiff::Timestamp;
use rusqlite::{Connection, Result};
use std::path::{Path, PathBuf};

pub struct SqliteConnectionManager {
    source: PathBuf,
}

impl SqliteConnectionManager {
    pub fn file(path: impl AsRef<Path>) -> Self {
        Self { source: path.as_ref().to_path_buf() }
    }

    pub fn memory() -> Self {
        Self { source: format!("file:{}?mode=memory&cache=shared", db_name()).into() }
    }
}

impl r2d2::ManageConnection for SqliteConnectionManager {
    type Connection = Connection;
    type Error = rusqlite::Error;

    fn connect(&self) -> Result<Connection> {
        let connection = Connection::open(&self.source)?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        // Jiff parses both formats, but SQLite compares them as text by default.
        // Compare the parsed timestamps so expiry checks and sorting use chronological order.
        connection.create_collation("timestamp", |left, right| {
            left.parse::<Timestamp>().ok().cmp(&right.parse::<Timestamp>().ok())
        })?;
        Ok(connection)
    }

    fn is_valid(&self, _conn: &mut Connection) -> Result<()> {
        Ok(())
    }

    fn has_broken(&self, _: &mut Connection) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r2d2::ManageConnection;

    #[test]
    fn compares_legacy_and_native_timestamps() {
        let conn = SqliteConnectionManager::memory().connect().unwrap();
        let cutoff: Timestamp = "2026-01-01T12:00:00.12Z".parse().unwrap();
        for (stored, expected) in [
            ("2026-01-01 12:00:00.120+00:00", (false, true)),
            ("2026-01-01 12:00:00.120000001+00:00", (true, false)),
            ("2026-01-01T12:00:00Z", (false, false)),
            ("2026-01-01T12:00:00.1Z", (false, false)),
        ] {
            let actual: (bool, bool) = conn
                .query_row("select ?1 collate timestamp > ?2, ?1 collate timestamp = ?2", (stored, cutoff), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(actual, expected, "{stored}");
        }
    }
}
