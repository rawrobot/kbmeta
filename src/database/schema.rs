use anyhow::{Context, Result};
use rusqlite::Connection;

/// Ensures the SQLite schema required by Phase 1 exists.
pub fn ensure_schema(conn: &Connection) -> Result<()> {
    migrate_phase2_concepts(conn)?;
    conn.execute_batch(
        "
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS documents (
          id INTEGER PRIMARY KEY,
          path TEXT UNIQUE NOT NULL,
          title TEXT,
          description TEXT,
          doc_type TEXT,
          content_hash TEXT NOT NULL,
          indexed_at_utc TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS tags (
          id INTEGER PRIMARY KEY,
          name TEXT UNIQUE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS topics (
          id INTEGER PRIMARY KEY,
          name TEXT UNIQUE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS technologies (
          id INTEGER PRIMARY KEY,
          name TEXT UNIQUE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS languages (
          id INTEGER PRIMARY KEY,
          name TEXT UNIQUE NOT NULL
        );

        CREATE TABLE IF NOT EXISTS document_tags (
          document_id INTEGER NOT NULL,
          tag_id INTEGER NOT NULL,
          PRIMARY KEY (document_id, tag_id)
        );

        CREATE TABLE IF NOT EXISTS document_topics (
          document_id INTEGER NOT NULL,
          topic_id INTEGER NOT NULL,
          PRIMARY KEY (document_id, topic_id)
        );

        CREATE TABLE IF NOT EXISTS document_technologies (
          document_id INTEGER NOT NULL,
          technology_id INTEGER NOT NULL,
          PRIMARY KEY (document_id, technology_id)
        );

        CREATE TABLE IF NOT EXISTS document_languages (
          document_id INTEGER NOT NULL,
          language_id INTEGER NOT NULL,
          PRIMARY KEY (document_id, language_id)
        );

        CREATE TABLE IF NOT EXISTS concepts (
          id INTEGER PRIMARY KEY,
          namespace TEXT NOT NULL CHECK(namespace IN ('tag', 'topic', 'technology', 'language')),
          canonical_name TEXT NOT NULL,
          canonical_key TEXT NOT NULL,
          UNIQUE(namespace, canonical_key)
        );

        CREATE TABLE IF NOT EXISTS concept_aliases (
          namespace TEXT NOT NULL CHECK(namespace IN ('tag', 'topic', 'technology', 'language')),
          alias TEXT NOT NULL,
          alias_key TEXT NOT NULL,
          concept_id INTEGER NOT NULL REFERENCES concepts(id) ON DELETE CASCADE,
          PRIMARY KEY(namespace, alias_key)
        );
        ",
    )
    .with_context(|| "failed to initialize SQLite schema")?;

    Ok(())
}

/// Drops unreleased Phase 2 concept tables so the current DDL can recreate them.
fn migrate_phase2_concepts(conn: &Connection) -> Result<()> {
    conn.execute_batch("DROP TABLE IF EXISTS concept_values;")
        .with_context(|| "failed to drop concept_values")?;
    let columns: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('concepts')",
        [],
        |r| r.get(0),
    )?;
    let has_key: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('concepts') WHERE name = 'canonical_key'",
        [],
        |r| r.get(0),
    )?;
    if columns > 0 && has_key == 0 {
        conn.execute_batch("DROP TABLE IF EXISTS concept_aliases; DROP TABLE concepts;")
            .with_context(|| "failed to migrate Phase 2 concept tables")?;
    }
    Ok(())
}
