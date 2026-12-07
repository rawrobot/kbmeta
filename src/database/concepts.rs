//! SQLite storage of vocabulary alias groups (`concepts`, `concept_aliases`).

use crate::vocabulary_groups::{Group, GroupDocument, Namespace, term_key};
use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction, params};

/// Reads all stored groups, normalized, with empty `no_aliases`.
pub fn read_groups(conn: &Connection) -> Result<GroupDocument> {
    let mut doc = GroupDocument::default();
    let mut concepts = conn.prepare(
        "SELECT id, canonical_name FROM concepts WHERE namespace = ?1 ORDER BY canonical_name",
    )?;
    let mut aliases =
        conn.prepare("SELECT alias FROM concept_aliases WHERE concept_id = ?1 ORDER BY alias")?;
    for ns in Namespace::ALL {
        let rows = concepts
            .query_map([ns.sql()], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, canonical) in rows {
            let aliases = aliases
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            doc.get_mut(ns).groups.push(Group { canonical, aliases });
        }
    }
    doc.normalize();
    Ok(doc)
}

/// Replaces all stored groups with the ones in `doc`.
#[allow(dead_code)] // consumed by Task 5 (import)
pub fn replace_groups(tx: &Transaction, doc: &GroupDocument) -> Result<()> {
    tx.execute_batch("DELETE FROM concept_aliases; DELETE FROM concepts;")
        .context("failed to clear concept tables")?;
    let mut insert_concept = tx.prepare(
        "INSERT INTO concepts(namespace, canonical_name, canonical_key) VALUES (?1, ?2, ?3)",
    )?;
    let mut insert_alias = tx.prepare(
        "INSERT INTO concept_aliases(namespace, alias, alias_key, concept_id) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ns in Namespace::ALL {
        for group in &doc.get(ns).groups {
            insert_concept
                .execute(params![
                    ns.sql(),
                    group.canonical,
                    term_key(&group.canonical)
                ])
                .with_context(|| format!("failed to insert group {:?}", group.canonical))?;
            let id = tx.last_insert_rowid();
            for alias in &group.aliases {
                insert_alias
                    .execute(params![ns.sql(), alias, term_key(alias), id])
                    .with_context(|| format!("failed to insert alias {alias:?}"))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::schema::ensure_schema;

    fn group(c: &str, a: &[&str]) -> Group {
        Group {
            canonical: c.into(),
            aliases: a.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn doc() -> GroupDocument {
        let mut d = GroupDocument::default();
        d.get_mut(Namespace::Technology)
            .groups
            .push(group("Git", &["git scm"]));
        d.get_mut(Namespace::Topic)
            .groups
            .push(group("version-control", &["source control", "scm"]));
        d.normalize();
        d
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure_schema(&conn).unwrap();
        conn
    }

    fn replace(conn: &mut Connection, d: &GroupDocument) {
        let tx = conn.transaction().unwrap();
        replace_groups(&tx, d).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn replace_then_read_roundtrip() {
        let mut conn = db();
        let d = doc();
        replace(&mut conn, &d);
        assert_eq!(read_groups(&conn).unwrap(), d);
    }

    #[test]
    fn replace_removes_missing_groups() {
        let mut conn = db();
        let mut d = doc();
        d.get_mut(Namespace::Technology)
            .groups
            .push(group("GitHub", &["gh"]));
        d.normalize();
        replace(&mut conn, &d);
        replace(&mut conn, &doc());
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM concepts WHERE canonical_name = 'GitHub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM concept_aliases WHERE alias = 'gh' OR concept_id NOT IN (SELECT id FROM concepts)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0);
    }

    #[test]
    fn alias_keys_are_lowercase() {
        let mut conn = db();
        let mut d = GroupDocument::default();
        d.get_mut(Namespace::Technology)
            .groups
            .push(group("Git", &["Git SCM"]));
        replace(&mut conn, &d);
        let key: String = conn
            .query_row("SELECT alias_key FROM concept_aliases", [], |r| r.get(0))
            .unwrap();
        assert_eq!(key, "git scm");
    }

    #[test]
    fn migrates_phase2_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE concepts (id INTEGER PRIMARY KEY, namespace TEXT NOT NULL, canonical_name TEXT NOT NULL);
             CREATE TABLE concept_values (namespace TEXT, value TEXT, concept_id INTEGER);
             CREATE TABLE concept_aliases (namespace TEXT, alias TEXT, concept_id INTEGER);
             INSERT INTO concepts(namespace, canonical_name) VALUES ('tag', 'x');",
        )
        .unwrap();
        ensure_schema(&conn).unwrap();
        let values: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'concept_values'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(values, 0);
        let key: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('concepts') WHERE name = 'canonical_key'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(key, 1);
    }
}
