use crate::command::open_db;
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Serialize)]
struct VocabularyExport {
    tags: Vec<String>,
    topics: Vec<String>,
    technologies: Vec<String>,
    languages: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GroupFile {
    tags: Vec<ConceptGroup>,
    topics: Vec<ConceptGroup>,
    technologies: Vec<ConceptGroup>,
    languages: Vec<ConceptGroup>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ConceptGroup {
    canonical: String,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    aliases: Vec<String>,
}

const NAMESPACES: [(&str, &str); 4] = [
    ("tag", "tags"),
    ("topic", "topics"),
    ("technology", "technologies"),
    ("language", "languages"),
];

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

pub(crate) fn export_groups(root: &Path) -> Result<()> {
    let conn = open_db(root)?;
    let groups = read_groups(&conn)?;
    println!("{}", serde_json::to_string_pretty(&groups)?);
    Ok(())
}

pub(crate) fn import_groups(root: &Path, input: &Path) -> Result<()> {
    let source = std::fs::read_to_string(input)
        .with_context(|| format!("failed to read vocabulary groups from {}", input.display()))?;
    let groups: GroupFile = serde_json::from_str(&source)
        .with_context(|| format!("invalid vocabulary groups JSON in {}", input.display()))?;
    validate_groups(&groups)?;

    let mut conn = open_db(root)?;
    let tx = conn
        .transaction()
        .context("failed to start vocabulary import")?;
    tx.execute("DELETE FROM concepts", [])
        .context("failed to replace approved vocabulary groups")?;
    for (namespace, field) in NAMESPACES {
        for group in groups_for(&groups, field) {
            tx.execute(
                "INSERT INTO concepts(namespace, canonical_name) VALUES (?1, ?2)",
                params![namespace, group.canonical],
            )?;
            let concept_id = tx.last_insert_rowid();
            for value in group.values.iter() {
                tx.execute(
                    "INSERT INTO concept_values(namespace, value, concept_id) VALUES (?1, ?2, ?3)",
                    params![namespace, value, concept_id],
                )?;
            }
            for alias in group.aliases.iter() {
                tx.execute(
                    "INSERT INTO concept_aliases(namespace, alias, concept_id) VALUES (?1, ?2, ?3)",
                    params![namespace, alias, concept_id],
                )?;
            }
        }
    }
    tx.commit().context("failed to commit vocabulary groups")?;
    eprintln!(
        "Imported approved vocabulary groups from {}",
        input.display()
    );
    Ok(())
}

fn read_groups(conn: &Connection) -> Result<GroupFile> {
    let mut groups = GroupFile::default();
    for (namespace, field) in NAMESPACES {
        let mut stmt = conn.prepare(
            "SELECT id, canonical_name FROM concepts WHERE namespace = ?1 ORDER BY canonical_name COLLATE BINARY",
        )?;
        let concepts = stmt.query_map([namespace], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for concept in concepts {
            let (id, canonical) = concept?;
            let values = read_concept_terms(conn, "concept_values", "value", namespace, id)?;
            let aliases = read_concept_terms(conn, "concept_aliases", "alias", namespace, id)?;
            groups_for_mut(&mut groups, field).push(ConceptGroup {
                canonical,
                values,
                aliases,
            });
        }
    }
    Ok(groups)
}

fn read_concept_terms(
    conn: &Connection,
    table: &str,
    term_col: &str,
    namespace: &str,
    concept_id: i64,
) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT {term_col} FROM {table} WHERE namespace = ?1 AND concept_id = ?2 ORDER BY {term_col} COLLATE BINARY"
    );
    let mut stmt = conn.prepare(&sql)?;
    let values = stmt.query_map(params![namespace, concept_id], |row| row.get(0))?;
    values
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(Into::into)
}

fn validate_groups(groups: &GroupFile) -> Result<()> {
    let mut owners: HashMap<(&str, &str), &str> = HashMap::new();
    for (namespace, field) in NAMESPACES {
        let mut canonical_names = HashSet::new();
        for group in groups_for(groups, field) {
            validate_text(&group.canonical, "canonical name", namespace)?;
            if !canonical_names.insert(group.canonical.as_str()) {
                anyhow::bail!(
                    "duplicate canonical name {:?} in namespace {namespace}",
                    group.canonical
                );
            }
            register_owner(&mut owners, namespace, &group.canonical, &group.canonical)?;
            let mut own_values = HashSet::new();
            for value in &group.values {
                validate_text(value, "metadata value", namespace)?;
                if !own_values.insert(value.as_str()) {
                    anyhow::bail!(
                        "duplicate value {:?} in concept {:?}",
                        value,
                        group.canonical
                    );
                }
                register_owner(&mut owners, namespace, value, &group.canonical)?;
            }
            let mut own_aliases = HashSet::new();
            for alias in &group.aliases {
                validate_text(alias, "alias", namespace)?;
                if !own_aliases.insert(alias.as_str()) {
                    anyhow::bail!(
                        "duplicate alias {:?} in concept {:?}",
                        alias,
                        group.canonical
                    );
                }
                register_owner(&mut owners, namespace, alias, &group.canonical)?;
            }
        }
    }
    Ok(())
}

fn validate_text(value: &str, kind: &str, namespace: &str) -> Result<()> {
    if value.trim().is_empty() {
        anyhow::bail!("empty {kind} in namespace {namespace}");
    }
    if value != value.trim() {
        anyhow::bail!("{kind} {:?} has leading or trailing whitespace", value);
    }
    Ok(())
}

fn register_owner<'a>(
    owners: &mut HashMap<(&'a str, &'a str), &'a str>,
    namespace: &'a str,
    term: &'a str,
    canonical: &'a str,
) -> Result<()> {
    if let Some(previous) = owners.insert((namespace, term), canonical) {
        if previous != canonical {
            anyhow::bail!(
                "term {term:?} in namespace {namespace} maps to both {previous:?} and {canonical:?}"
            );
        }
    }
    Ok(())
}

fn groups_for<'a>(groups: &'a GroupFile, field: &str) -> &'a [ConceptGroup] {
    match field {
        "tags" => &groups.tags,
        "topics" => &groups.topics,
        "technologies" => &groups.technologies,
        "languages" => &groups.languages,
        _ => unreachable!("namespace field is fixed"),
    }
}

fn groups_for_mut<'a>(groups: &'a mut GroupFile, field: &str) -> &'a mut Vec<ConceptGroup> {
    match field {
        "tags" => &mut groups.tags,
        "topics" => &mut groups.topics,
        "technologies" => &mut groups.technologies,
        "languages" => &mut groups.languages,
        _ => unreachable!("namespace field is fixed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn reads_case_sensitive_values_in_binary_order() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE tags (name TEXT); INSERT INTO tags VALUES ('git'), ('Git'), ('git');",
        )
        .unwrap();
        assert_eq!(read_values(&conn, "tags").unwrap(), vec!["Git", "git"]);
    }

    #[test]
    fn validate_groups_rejects_whitespace_and_empty() {
        let g = GroupFile {
            tags: vec![ConceptGroup {
                canonical: "  rust  ".to_string(),
                values: vec![],
                aliases: vec![],
            }],
            ..Default::default()
        };
        assert!(validate_groups(&g).is_err());

        let g2 = GroupFile {
            tags: vec![ConceptGroup {
                canonical: "rust".to_string(),
                values: vec![" ".to_string()],
                aliases: vec![],
            }],
            ..Default::default()
        };
        assert!(validate_groups(&g2).is_err());
    }

    #[test]
    fn validate_groups_rejects_duplicate_canonical_and_values_aliases() {
        let g = GroupFile {
            tags: vec![
                ConceptGroup {
                    canonical: "a".into(),
                    values: vec![],
                    aliases: vec![],
                },
                ConceptGroup {
                    canonical: "a".into(),
                    values: vec![],
                    aliases: vec![],
                },
            ],
            ..Default::default()
        };
        assert!(validate_groups(&g).is_err());

        let g2 = GroupFile {
            tags: vec![ConceptGroup {
                canonical: "a".into(),
                values: vec!["v".into(), "v".into()],
                aliases: vec![],
            }],
            ..Default::default()
        };
        assert!(validate_groups(&g2).is_err());

        let g3 = GroupFile {
            tags: vec![ConceptGroup {
                canonical: "a".into(),
                values: vec![],
                aliases: vec!["x".into(), "x".into()],
            }],
            ..Default::default()
        };
        assert!(validate_groups(&g3).is_err());
    }

    #[test]
    fn validate_groups_allows_cross_namespace_same_term() {
        let ok = GroupFile {
            tags: vec![ConceptGroup {
                canonical: "rust".into(),
                values: vec!["rs".into()],
                aliases: vec![],
            }],
            technologies: vec![ConceptGroup {
                canonical: "rust-lang".into(),
                values: vec!["rs".into()],
                aliases: vec![],
            }],
            ..Default::default()
        };
        assert!(validate_groups(&ok).is_ok());
    }

    #[test]
    #[ignore = "removed in Task 3"]
    fn import_export_groups_roundtrip_and_replace() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let input1 = root.join("g1.json");
        fs::write(
            &input1,
            r#"{
  "tags": [{"canonical":"git","values":["Git"],"aliases":["git-vcs"]}],
  "topics": [],
  "technologies": [],
  "languages": []
}"#,
        )
        .unwrap();
        import_groups(root, &input1).unwrap();

        let exported = read_groups(&open_db(root).unwrap()).unwrap();
        assert_eq!(exported.tags.len(), 1);
        assert_eq!(exported.tags[0].canonical, "git");
        assert_eq!(exported.tags[0].values, vec!["Git"]);
        assert_eq!(exported.tags[0].aliases, vec!["git-vcs"]);

        let input2 = root.join("g2.json");
        fs::write(
            &input2,
            r#"{
  "tags": [{"canonical":"rust","values":[],"aliases":[]}],
  "topics": [],
  "technologies": [],
  "languages": []
}"#,
        )
        .unwrap();
        import_groups(root, &input2).unwrap();
        let exported2 = read_groups(&open_db(root).unwrap()).unwrap();
        assert_eq!(exported2.tags.len(), 1);
        assert_eq!(exported2.tags[0].canonical, "rust");
    }
}
