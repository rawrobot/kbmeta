use crate::command::open_db;
use crate::database::concepts::{read_groups, replace_groups};
use crate::vocabulary_groups::{GroupDocument, Namespace, diff, render_diff, term_key};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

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

pub(crate) fn dump(root: &Path, output: Option<&Path>, dry_run: bool) -> Result<()> {
    let conn = open_db(root)?;
    let yaml = build_dump(&conn)?.to_yaml();
    match output {
        Some(path) if dry_run => {
            println!("dry-run: would write {}; nothing written", path.display());
        }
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

const SNAPSHOT: &str = ".kb/vocab/search-aliases.yaml";
const SNAPSHOT_PREV: &str = ".kb/vocab/search-aliases.prev.yaml";

/// Writes the current dump to the snapshot path, moving any existing snapshot
/// to the `.prev` path. Returns the snapshot path and the `.prev` path when a
/// previous snapshot was rotated.
fn write_snapshot(root: &Path, conn: &Connection) -> Result<(PathBuf, Option<PathBuf>)> {
    let yaml = build_dump(conn)?.to_yaml();
    let snapshot = root.join(SNAPSHOT);
    let prev = root.join(SNAPSHOT_PREV);
    let dir = snapshot.parent().expect("snapshot path has a parent");
    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let rotated = if snapshot.exists() {
        std::fs::rename(&snapshot, &prev)
            .with_context(|| format!("failed to move snapshot to {}", prev.display()))?;
        Some(prev)
    } else {
        None
    };
    std::fs::write(&snapshot, yaml)
        .with_context(|| format!("failed to write {}", snapshot.display()))?;
    Ok((snapshot, rotated))
}

/// Replaces all stored groups with the file's content, then writes a snapshot.
/// Snapshot failures only warn: the import itself has already committed.
pub(crate) fn import(root: &Path, input: &Path, dry_run: bool) -> Result<()> {
    let proposed = load_document(input)?;
    let mut conn = open_db(root)?;
    let current = read_groups(&conn)?;
    print!("{}", render_diff(&diff(&current, &proposed)));
    if dry_run {
        println!("dry-run: nothing written");
        return Ok(());
    }
    let tx = conn.transaction()?;
    replace_groups(&tx, &proposed)?;
    tx.commit()?;
    match write_snapshot(root, &conn) {
        Ok((snapshot, rotated)) => {
            eprintln!("snapshot written: {}", snapshot.display());
            if let Some(prev) = rotated {
                eprintln!("previous snapshot: {}", prev.display());
            }
        }
        Err(error) => eprintln!("warning: groups imported but snapshot failed: {error:#}"),
    }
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

    const A: &str = "version: 1\ntechnologies:\n  groups:\n    Git:\n      aliases:\n        - git scm\n    GitHub:\n      aliases:\n        - github.com\n";
    const B: &str =
        "version: 1\ntechnologies:\n  groups:\n    Git:\n      aliases:\n        - git scm\n";

    fn ws() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn put(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn canon(root: &Path) -> Vec<String> {
        let conn = open_db(root).unwrap();
        read_groups(&conn)
            .unwrap()
            .get(Namespace::Technology)
            .groups
            .iter()
            .map(|g| g.canonical.clone())
            .collect()
    }

    fn snap(root: &Path) -> String {
        std::fs::read_to_string(root.join(SNAPSHOT)).unwrap()
    }

    #[test]
    fn import_replaces_groups() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        assert_eq!(canon(d.path()), vec!["Git", "GitHub"]);
        import(d.path(), &put(d.path(), "b.yaml", B), false).unwrap();
        assert_eq!(canon(d.path()), vec!["Git"]);
    }

    #[test]
    fn import_invalid_leaves_db_and_snapshot_untouched() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        let before = snap(d.path());
        let bad = put(d.path(), "bad.yaml", "version: 2\n");
        assert!(import(d.path(), &bad, false).is_err());
        assert_eq!(canon(d.path()), vec!["Git", "GitHub"]);
        assert_eq!(snap(d.path()), before);
        assert!(!d.path().join(SNAPSHOT_PREV).exists());
    }

    #[test]
    fn import_writes_snapshot_equal_to_dump() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        let conn = open_db(d.path()).unwrap();
        assert_eq!(snap(d.path()), build_dump(&conn).unwrap().to_yaml());
    }

    #[test]
    fn import_rotates_previous_snapshot() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        let first = snap(d.path());
        import(d.path(), &put(d.path(), "b.yaml", B), false).unwrap();
        let prev = std::fs::read_to_string(d.path().join(SNAPSHOT_PREV)).unwrap();
        assert_eq!(prev, first);
        assert_ne!(snap(d.path()), first);
    }

    #[test]
    fn import_from_snapshot_path_itself() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", B), false).unwrap();
        let path = d.path().join(SNAPSHOT);
        let mut edited = std::fs::read_to_string(&path).unwrap();
        edited = edited.replace(
            "technologies:\n  groups:\n",
            "technologies:\n  groups:\n    Rust:\n      aliases:\n        - rustlang\n",
        );
        std::fs::write(&path, &edited).unwrap();
        import(d.path(), &path, false).unwrap();
        assert!(canon(d.path()).contains(&"Rust".to_string()));
        let prev = std::fs::read_to_string(d.path().join(SNAPSHOT_PREV)).unwrap();
        assert_eq!(prev, edited);
        assert!(snap(d.path()).contains("Rust"));
    }

    #[test]
    fn import_roundtrip_stable() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        let conn = open_db(d.path()).unwrap();
        let first = build_dump(&conn).unwrap().to_yaml();
        drop(conn);
        import(d.path(), &put(d.path(), "dump.yaml", &first), false).unwrap();
        let conn = open_db(d.path()).unwrap();
        assert_eq!(build_dump(&conn).unwrap().to_yaml(), first);
    }

    #[test]
    fn import_snapshot_failure_warns() {
        let d = ws();
        drop(open_db(d.path()).unwrap());
        std::fs::write(d.path().join(".kb/vocab"), "not a dir").unwrap();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        assert_eq!(canon(d.path()), vec!["Git", "GitHub"]);
    }

    #[test]
    fn import_dry_run_touches_nothing() {
        let d = ws();
        import(d.path(), &put(d.path(), "a.yaml", A), false).unwrap();
        let before = snap(d.path());
        import(d.path(), &put(d.path(), "b.yaml", B), true).unwrap();
        assert_eq!(canon(d.path()), vec!["Git", "GitHub"]);
        assert_eq!(snap(d.path()), before);
        assert!(!d.path().join(SNAPSHOT_PREV).exists());
    }

    #[test]
    fn dump_dry_run_writes_no_file() {
        let d = ws();
        let out = d.path().join("out.yaml");
        dump(d.path(), Some(&out), true).unwrap();
        assert!(!out.exists());
        dump(d.path(), Some(&out), false).unwrap();
        assert!(out.exists());
    }
}
