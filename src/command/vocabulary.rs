use crate::command::open_db;
use crate::database::concepts::read_groups;
use crate::vocabulary_groups::{GroupDocument, Namespace, diff, render_diff, term_key};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Serialize)]
struct VocabularyExport {
    tags: Vec<String>,
    topics: Vec<String>,
    technologies: Vec<String>,
    languages: Vec<String>,
}

pub(crate) fn run(root: &Path) -> Result<()> {
    let conn = open_db(root)?;
    let export = VocabularyExport {
        tags: read_values(&conn, "tags")?,
        topics: read_values(&conn, "topics")?,
        technologies: read_values(&conn, "technologies")?,
        languages: read_values(&conn, "languages")?,
    };
    println!("{}", serde_json::to_string_pretty(&export)?);
    Ok(())
}

fn read_values(conn: &Connection, table: &str) -> Result<Vec<String>> {
    // Table names come only from this module's fixed namespace list.
    let sql = format!("SELECT DISTINCT name FROM {table} ORDER BY name COLLATE BINARY");
    let mut statement = conn
        .prepare(&sql)
        .with_context(|| format!("failed to prepare vocabulary query for {table}"))?;
    let rows = statement
        .query_map([], |row| row.get(0))
        .with_context(|| format!("failed to read {table} vocabulary"))?;
    rows.collect::<rusqlite::Result<Vec<String>>>()
        .with_context(|| format!("failed to collect {table} vocabulary"))
}

/// Builds the dump document: stored groups plus indexed values they do not cover.
pub(crate) fn build_dump(conn: &Connection) -> Result<GroupDocument> {
    let mut doc = read_groups(conn)?;
    for ns in Namespace::ALL {
        let values = read_values(conn, ns.table())?;
        let data = doc.get_mut(ns);
        let mut seen: HashSet<String> = HashSet::new();
        for group in &data.groups {
            seen.insert(term_key(&group.canonical));
            seen.extend(group.aliases.iter().map(|a| term_key(a)));
        }
        // Values arrive in binary order, so the first of each key wins.
        data.no_aliases = values
            .into_iter()
            .filter(|v| seen.insert(term_key(v)))
            .collect();
    }
    doc.normalize();
    Ok(doc)
}

pub(crate) fn dump(root: &Path, output: Option<&Path>) -> Result<()> {
    let conn = open_db(root)?;
    let yaml = build_dump(&conn)?.to_yaml();
    match output {
        Some(path) => std::fs::write(path, &yaml)
            .with_context(|| format!("failed to write {}", path.display()))?,
        None => print!("{yaml}"),
    }
    Ok(())
}

/// Reads and validates a group file; prints each error to stderr and bails.
pub(crate) fn load_document(input: &Path) -> Result<GroupDocument> {
    let text = std::fs::read_to_string(input)
        .with_context(|| format!("failed to read {}", input.display()))?;
    GroupDocument::parse(&text).map_err(|errors| {
        for error in &errors {
            eprintln!("{error}");
        }
        anyhow::anyhow!("invalid vocabulary file: {} errors", errors.len())
    })
}

pub(crate) fn diff_file(root: &Path, input: &Path) -> Result<()> {
    let proposed = load_document(input)?;
    let conn = open_db(root)?;
    let current = read_groups(&conn)?;
    print!("{}", render_diff(&diff(&current, &proposed)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_case_sensitive_values_in_binary_order() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tags (name TEXT); INSERT INTO tags VALUES ('git'), ('Git'), ('git');",
        )
        .unwrap();
        assert_eq!(read_values(&conn, "tags").unwrap(), vec!["Git", "git"]);
    }

    fn conn_with_schema() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        for t in ["tags", "topics", "technologies", "languages"] {
            conn.execute_batch(&format!("CREATE TABLE {t} (name TEXT);"))
                .unwrap();
        }
        conn.execute_batch(
            "CREATE TABLE concepts (id INTEGER PRIMARY KEY, namespace TEXT, canonical_name TEXT, canonical_key TEXT);
             CREATE TABLE concept_aliases (id INTEGER PRIMARY KEY, namespace TEXT, alias TEXT, alias_key TEXT, concept_id INTEGER);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn dump_lists_uncovered_values() {
        let conn = conn_with_schema();
        conn.execute_batch("INSERT INTO tags VALUES ('Git'), ('git'), ('rust');")
            .unwrap();
        let doc = build_dump(&conn).unwrap();
        assert_eq!(doc.get(Namespace::Tag).no_aliases, vec!["Git", "rust"]);
        assert!(doc.get(Namespace::Tag).groups.is_empty());
    }

    #[test]
    fn dump_omits_grouped_values() {
        let conn = conn_with_schema();
        conn.execute_batch(
            "INSERT INTO technologies VALUES ('Git'), ('git'), ('GitHub');
             INSERT INTO concepts VALUES (1, 'technology', 'Git', 'git');
             INSERT INTO concept_aliases VALUES (1, 'technology', 'git scm', 'git scm', 1);",
        )
        .unwrap();
        let doc = build_dump(&conn).unwrap();
        let ns = doc.get(Namespace::Technology);
        assert_eq!(ns.no_aliases, vec!["GitHub"]);
        assert_eq!(ns.groups.len(), 1);
        assert_eq!(ns.groups[0].canonical, "Git");
    }

    #[test]
    fn dump_keeps_unindexed_groups() {
        let conn = conn_with_schema();
        conn.execute_batch(
            "INSERT INTO concepts VALUES (1, 'topic', 'Ops', 'ops');
             INSERT INTO concept_aliases VALUES (1, 'topic', 'devops', 'devops', 1);",
        )
        .unwrap();
        let doc = build_dump(&conn).unwrap();
        let ns = doc.get(Namespace::Topic);
        assert_eq!(ns.groups.len(), 1);
        assert_eq!(ns.groups[0].aliases, vec!["devops"]);
        assert!(ns.no_aliases.is_empty());
    }
}
