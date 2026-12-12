# Enabling SQLite WAL Mode in Rust

To prevent database lock errors during concurrent reads and writes, enable Write-Ahead Logging (WAL) when opening your connection with `sqlx`.

```rust
use sqlx::sqlite::SqliteConnectOptions;
use std::str::FromStr;

async fn open_db() -> Result<SqliteConnectOptions, sqlx::Error> {
    let opts = SqliteConnectOptions::from_str("sqlite://app.db")?
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);
    Ok(opts)
}
```

You can verify the active mode directly using the `sqlite3` CLI:

```bash
sqlite3 app.db "PRAGMA journal_mode;"
```
