//! Search-alias group document: model, YAML parse/emit and validation.
//!
//! Pure module (no I/O, no database). See the vocabulary search aliases design,
//! section 6, for the format and validation rules.

use okf::yaml::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// A metadata namespace that can carry alias groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    Tag,
    Topic,
    Technology,
    Language,
}

impl Namespace {
    pub const ALL: [Namespace; 4] = [
        Namespace::Tag,
        Namespace::Topic,
        Namespace::Technology,
        Namespace::Language,
    ];

    /// SQL discriminator value.
    pub fn sql(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Topic => "topic",
            Self::Technology => "technology",
            Self::Language => "language",
        }
    }

    /// Top-level YAML key.
    pub fn yaml_key(self) -> &'static str {
        match self {
            Self::Tag => "tags",
            Self::Topic => "topics",
            Self::Technology => "technologies",
            Self::Language => "languages",
        }
    }

    /// Table that holds the indexed values of this namespace.
    pub fn table(self) -> &'static str {
        self.yaml_key()
    }

    fn index(self) -> usize {
        match self {
            Self::Tag => 0,
            Self::Topic => 1,
            Self::Technology => 2,
            Self::Language => 3,
        }
    }
}

/// One canonical name with its aliases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub canonical: String,
    pub aliases: Vec<String>,
}

/// The groups and the uncovered indexed values of one namespace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamespaceGroups {
    pub groups: Vec<Group>,
    pub no_aliases: Vec<String>,
}

/// A full group document: one `NamespaceGroups` per `Namespace`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupDocument {
    namespaces: [NamespaceGroups; 4],
}

/// One validation finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub namespace: Option<Namespace>,
    pub term: Option<String>,
    pub message: String,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(ns) = self.namespace {
            write!(f, "{}: ", ns.yaml_key())?;
        }
        if let Some(term) = &self.term {
            write!(f, "{term}: ")?;
        }
        f.write_str(&self.message)
    }
}

/// Case-folded comparison key of a term.
pub fn term_key(term: &str) -> String {
    term.to_lowercase()
}

impl GroupDocument {
    pub fn get(&self, ns: Namespace) -> &NamespaceGroups {
        &self.namespaces[ns.index()]
    }

    pub fn get_mut(&mut self, ns: Namespace) -> &mut NamespaceGroups {
        &mut self.namespaces[ns.index()]
    }

    /// Parses and validates a YAML document, reporting every error found.
    pub fn parse(text: &str) -> Result<GroupDocument, Vec<ValidationError>> {
        let root = match Value::parse(text) {
            Ok(v) => v,
            Err(e) => return Err(vec![err(None, None, format!("invalid YAML: {e}"))]),
        };
        let mut errors = Vec::new();
        let doc = walk_root(&root, &mut errors);
        for ns in Namespace::ALL {
            validate_namespace(ns, doc.get(ns), &mut errors);
        }
        if errors.is_empty() {
            Ok(doc)
        } else {
            Err(errors)
        }
    }

    /// Sorts groups by canonical (binary), and aliases / no_aliases.
    pub fn normalize(&mut self) {
        for ns in &mut self.namespaces {
            ns.groups.sort_by(|a, b| a.canonical.cmp(&b.canonical));
            for g in &mut ns.groups {
                g.aliases.sort();
            }
            ns.no_aliases.sort();
        }
    }

    /// Emits the normalized document with all four namespaces and `version: 1`.
    pub fn to_yaml(&self) -> String {
        let mut doc = self.clone();
        doc.normalize();
        let mut root = Mapping::new();
        root.insert("version", Value::Int(1));
        for ns in Namespace::ALL {
            let data = doc.get(ns);
            let mut groups = Mapping::new();
            for g in &data.groups {
                let mut m = Mapping::new();
                m.insert("aliases", strings(&g.aliases));
                groups.insert(g.canonical.clone(), Value::Mapping(m));
            }
            let mut m = Mapping::new();
            m.insert("groups", Value::Mapping(groups));
            m.insert("no_aliases", strings(&data.no_aliases));
            root.insert(ns.yaml_key(), Value::Mapping(m));
        }
        Value::Mapping(root).to_yaml_string()
    }
}

fn strings(items: &[String]) -> Value {
    Value::Sequence(items.iter().map(|s| Value::String(s.clone())).collect())
}

fn err(namespace: Option<Namespace>, term: Option<&str>, message: String) -> ValidationError {
    ValidationError {
        namespace,
        term: term.map(str::to_string),
        message,
    }
}

/// Scalar text of a term; floats use their shortest round-trip form.
fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::Float(f) => Some(format!("{f:?}")),
        other => other.as_display_string(),
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Int(_) | Value::Float(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a sequence",
        Value::Mapping(_) => "a mapping",
    }
}

fn walk_root(root: &Value, errors: &mut Vec<ValidationError>) -> GroupDocument {
    let mut doc = GroupDocument::default();
    let Some(map) = root.as_mapping() else {
        errors.push(err(
            None,
            None,
            format!(
                "rule 1: document root must be a mapping, found {}",
                kind(root)
            ),
        ));
        return doc;
    };
    let mut version_seen = false;
    for (k, v) in map {
        let key = scalar_text(k).unwrap_or_default();
        if key == "version" {
            version_seen = true;
            if v.as_int() != Some(1) {
                errors.push(err(
                    None,
                    None,
                    "rule 2: unsupported version, must be 1".into(),
                ));
            }
        } else if let Some(ns) = Namespace::ALL.iter().find(|n| n.yaml_key() == key) {
            walk_namespace(*ns, v, doc.get_mut(*ns), errors);
        } else {
            errors.push(err(
                None,
                Some(&key),
                "rule 3: unknown namespace (expected tags, topics, technologies or languages)"
                    .into(),
            ));
        }
    }
    if !version_seen {
        errors.push(err(
            None,
            None,
            "rule 2: missing version (must be 1)".into(),
        ));
    }
    doc
}

fn walk_namespace(
    ns: Namespace,
    v: &Value,
    out: &mut NamespaceGroups,
    errors: &mut Vec<ValidationError>,
) {
    let e = Some(ns);
    let map = match v {
        Value::Null => return,
        Value::Mapping(m) => m,
        other => {
            errors.push(err(
                e,
                None,
                format!("rule 1: expected a mapping, found {}", kind(other)),
            ));
            return;
        }
    };
    for (k, v) in map {
        match k.as_str() {
            Some("groups") => walk_groups(ns, v, out, errors),
            Some("no_aliases") => out.no_aliases = walk_terms(ns, None, "no_aliases", v, errors),
            _ => errors.push(err(
                e,
                scalar_text(k).as_deref(),
                "rule 3: unknown key (expected groups or no_aliases)".into(),
            )),
        }
    }
}

fn walk_groups(
    ns: Namespace,
    v: &Value,
    out: &mut NamespaceGroups,
    errors: &mut Vec<ValidationError>,
) {
    let e = Some(ns);
    let map = match v {
        Value::Null => return,
        Value::Mapping(m) => m,
        other => {
            errors.push(err(
                e,
                None,
                format!("rule 1: groups must be a mapping, found {}", kind(other)),
            ));
            return;
        }
    };
    for (k, gv) in map {
        let Some(canonical) = scalar_text(k) else {
            errors.push(err(
                e,
                None,
                format!("rule 1: group name must be a scalar, found {}", kind(k)),
            ));
            continue;
        };
        let mut aliases = Vec::new();
        match gv {
            Value::Null => {}
            Value::Mapping(gm) => {
                for (gk, av) in gm {
                    if gk.as_str() == Some("aliases") {
                        aliases = walk_terms(ns, Some(&canonical), "aliases", av, errors);
                    } else {
                        errors.push(err(
                            e,
                            Some(&canonical),
                            format!(
                                "rule 3: unknown group key {} (expected aliases)",
                                scalar_text(gk).unwrap_or_default()
                            ),
                        ));
                    }
                }
            }
            other => errors.push(err(
                e,
                Some(&canonical),
                format!("rule 1: group must be a mapping, found {}", kind(other)),
            )),
        }
        out.groups.push(Group { canonical, aliases });
    }
}

fn walk_terms(
    ns: Namespace,
    owner: Option<&str>,
    what: &str,
    v: &Value,
    errors: &mut Vec<ValidationError>,
) -> Vec<String> {
    let seq = match v {
        Value::Null => return Vec::new(),
        Value::Sequence(s) => s,
        other => {
            errors.push(err(
                Some(ns),
                owner,
                format!("rule 1: {what} must be a sequence, found {}", kind(other)),
            ));
            return Vec::new();
        }
    };
    let mut terms = Vec::new();
    for item in seq {
        match scalar_text(item) {
            Some(t) => terms.push(t),
            None => errors.push(err(
                Some(ns),
                owner,
                format!(
                    "rule 1: {what} entries must be scalars, found {}",
                    kind(item)
                ),
            )),
        }
    }
    terms
}

fn bad_term(term: &str) -> bool {
    term.is_empty() || term != term.trim()
}

fn validate_namespace(ns: Namespace, data: &NamespaceGroups, errors: &mut Vec<ValidationError>) {
    let e = Some(ns);
    let check_term = |t: &str, errors: &mut Vec<ValidationError>| {
        if bad_term(t) {
            let msg = if t.is_empty() {
                "rule 4: empty term"
            } else {
                "rule 4: term has leading or trailing whitespace"
            };
            errors.push(err(e, Some(t), msg.into()));
            false
        } else {
            true
        }
    };

    // Canonicals first so aliases can be checked against all of them.
    let mut canon_owner: HashMap<String, usize> = HashMap::new();
    for (i, g) in data.groups.iter().enumerate() {
        if !check_term(&g.canonical, errors) {
            continue;
        }
        let key = term_key(&g.canonical);
        match canon_owner.entry(key) {
            std::collections::hash_map::Entry::Occupied(_) => errors.push(err(
                e,
                Some(&g.canonical),
                "rule 5: duplicate canonical (same name ignoring case as another group)".into(),
            )),
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(i);
            }
        }
    }

    let mut alias_owner: HashMap<String, usize> = HashMap::new();
    for (i, g) in data.groups.iter().enumerate() {
        let own = term_key(&g.canonical);
        let mut seen: Vec<String> = Vec::new();
        for a in &g.aliases {
            if !check_term(a, errors) {
                continue;
            }
            let key = term_key(a);
            if key == own {
                errors.push(err(
                    e,
                    Some(a),
                    format!(
                        "rule 7: alias equals its own canonical {}; delete it",
                        g.canonical
                    ),
                ));
            } else if seen.contains(&key) {
                errors.push(err(
                    e,
                    Some(a),
                    format!("rule 8: duplicate alias in group {}", g.canonical),
                ));
            } else if let Some(&j) = canon_owner.get(&key).filter(|&&j| j != i) {
                errors.push(err(
                    e,
                    Some(a),
                    format!(
                        "rule 6: alias already is the canonical of group {}",
                        data.groups[j].canonical
                    ),
                ));
            } else if let Some(&j) = alias_owner.get(&key).filter(|&&j| j != i) {
                errors.push(err(
                    e,
                    Some(a),
                    format!(
                        "rule 6: alias already belongs to group {}",
                        data.groups[j].canonical
                    ),
                ));
            } else {
                alias_owner.entry(key.clone()).or_insert(i);
            }
            seen.push(key);
        }
    }

    let mut seen_no: Vec<String> = Vec::new();
    for t in &data.no_aliases {
        if !check_term(t, errors) {
            continue;
        }
        let key = term_key(t);
        if seen_no.contains(&key) {
            errors.push(err(e, Some(t), "rule 8: duplicate no_aliases entry".into()));
        } else if canon_owner.contains_key(&key) || alias_owner.contains_key(&key) {
            errors.push(err(
                e,
                Some(t),
                "rule 9: no_aliases entry is already a canonical or alias; remove it from no_aliases"
                    .into(),
            ));
        }
        seen_no.push(key);
    }
}

/// One difference between the stored groups and a proposed document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    AddedGroup {
        ns: Namespace,
        canonical: String,
    },
    RemovedGroup {
        ns: Namespace,
        canonical: String,
    },
    /// Same key, different display.
    RenamedGroup {
        ns: Namespace,
        from: String,
        to: String,
    },
    AddedAlias {
        ns: Namespace,
        canonical: String,
        alias: String,
    },
    RemovedAlias {
        ns: Namespace,
        canonical: String,
        alias: String,
    },
    RenamedAlias {
        ns: Namespace,
        canonical: String,
        from: String,
        to: String,
    },
}

/// Compares groups and aliases by case-folded key; `no_aliases` is ignored.
/// Order: namespace, canonical key, alias key.
pub fn diff(current: &GroupDocument, proposed: &GroupDocument) -> Vec<Change> {
    let mut changes = Vec::new();
    for ns in Namespace::ALL {
        let old: BTreeMap<String, &Group> = current
            .get(ns)
            .groups
            .iter()
            .map(|g| (term_key(&g.canonical), g))
            .collect();
        let new: BTreeMap<String, &Group> = proposed
            .get(ns)
            .groups
            .iter()
            .map(|g| (term_key(&g.canonical), g))
            .collect();
        let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        for key in keys {
            match (old.get(key), new.get(key)) {
                (None, Some(g)) => {
                    changes.push(Change::AddedGroup {
                        ns,
                        canonical: g.canonical.clone(),
                    });
                    // List the new group's aliases so reviewers see them.
                    diff_aliases(ns, g, &empty_like(g), &mut changes);
                }
                (Some(g), None) => {
                    changes.push(Change::RemovedGroup {
                        ns,
                        canonical: g.canonical.clone(),
                    });
                    diff_aliases(ns, &empty_like(g), g, &mut changes);
                }
                (Some(a), Some(b)) => {
                    if a.canonical != b.canonical {
                        changes.push(Change::RenamedGroup {
                            ns,
                            from: a.canonical.clone(),
                            to: b.canonical.clone(),
                        });
                    }
                    diff_aliases(ns, b, a, &mut changes);
                }
                (None, None) => {}
            }
        }
    }
    changes
}

fn empty_like(group: &Group) -> Group {
    Group {
        canonical: group.canonical.clone(),
        aliases: Vec::new(),
    }
}

fn diff_aliases(ns: Namespace, new: &Group, old: &Group, changes: &mut Vec<Change>) {
    let by_key = |g: &Group| -> BTreeMap<String, String> {
        g.aliases.iter().map(|a| (term_key(a), a.clone())).collect()
    };
    let old_aliases = by_key(old);
    let new_aliases = by_key(new);
    let keys: BTreeSet<&String> = old_aliases.keys().chain(new_aliases.keys()).collect();
    for key in keys {
        let canonical = new.canonical.clone();
        match (old_aliases.get(key), new_aliases.get(key)) {
            (None, Some(alias)) => changes.push(Change::AddedAlias {
                ns,
                canonical,
                alias: alias.clone(),
            }),
            (Some(alias), None) => changes.push(Change::RemovedAlias {
                ns,
                canonical,
                alias: alias.clone(),
            }),
            (Some(a), Some(b)) if a != b => changes.push(Change::RenamedAlias {
                ns,
                canonical,
                from: a.clone(),
                to: b.clone(),
            }),
            _ => {}
        }
    }
}

/// One line per change; `no changes` when empty.
pub fn render_diff(changes: &[Change]) -> String {
    if changes.is_empty() {
        return "no changes\n".to_string();
    }
    let mut out = String::new();
    for change in changes {
        let line = match change {
            Change::AddedGroup { ns, canonical } => format!("+ {}: {canonical}", ns.yaml_key()),
            Change::RemovedGroup { ns, canonical } => format!("- {}: {canonical}", ns.yaml_key()),
            Change::RenamedGroup { ns, from, to } => {
                format!("~ {}: {from} -> {to}", ns.yaml_key())
            }
            Change::AddedAlias {
                ns,
                canonical,
                alias,
            } => format!("+ {}: {canonical}: alias {alias}", ns.yaml_key()),
            Change::RemovedAlias {
                ns,
                canonical,
                alias,
            } => format!("- {}: {canonical}: alias {alias}", ns.yaml_key()),
            Change::RenamedAlias {
                ns,
                canonical,
                from,
                to,
            } => format!("~ {}: {canonical}: alias {from} -> {to}", ns.yaml_key()),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "version: 1

technologies:
  groups:
    Git:
      aliases:
        - git scm
    GitHub:
      aliases:
        - github.com
  no_aliases:
    - Rust
    - Python

topics:
  groups:
    version-control:
      aliases:
        - source control
        - source-control
        - scm
  no_aliases:
    - concurrency

tags:
  groups: {}
  no_aliases: []

languages:
  groups: {}
  no_aliases: []
";

    fn errs(text: &str) -> Vec<ValidationError> {
        GroupDocument::parse(text).expect_err("should be rejected")
    }

    fn has(errors: &[ValidationError], needle: &str) -> bool {
        errors.iter().any(|e| e.message.contains(needle))
    }

    fn tech(body: &str) -> String {
        format!("version: 1\ntechnologies:\n{body}")
    }

    #[test]
    fn parses_spec_example() {
        let d = GroupDocument::parse(SPEC).unwrap();
        let t = d.get(Namespace::Technology);
        assert_eq!(t.groups.len(), 2);
        assert_eq!(t.groups[0].canonical, "Git");
        assert_eq!(t.groups[0].aliases, vec!["git scm"]);
        assert_eq!(t.groups[1].canonical, "GitHub");
        assert_eq!(t.no_aliases, vec!["Rust", "Python"]);
        assert_eq!(d.get(Namespace::Tag), &NamespaceGroups::default());
    }

    #[test]
    fn missing_namespaces_are_empty() {
        let d = GroupDocument::parse("version: 1\n").unwrap();
        for ns in Namespace::ALL {
            assert_eq!(d.get(ns), &NamespaceGroups::default());
        }
    }

    #[test]
    fn emit_roundtrip_is_stable() {
        let d = GroupDocument::parse(SPEC).unwrap();
        let y = d.to_yaml();
        let mut sorted = d.clone();
        sorted.normalize();
        assert_eq!(GroupDocument::parse(&y).unwrap(), sorted);
        assert_eq!(y, d.to_yaml());
        assert_eq!(y, GroupDocument::parse(&y).unwrap().to_yaml());
        assert!(y.contains("version: 1"));
        for ns in Namespace::ALL {
            assert!(y.contains(&format!("{}:", ns.yaml_key())), "{y}");
        }
        let empty = GroupDocument::default().to_yaml();
        assert_eq!(
            GroupDocument::parse(&empty).unwrap(),
            GroupDocument::default()
        );
    }

    #[test]
    fn non_string_scalars_are_terms() {
        let d = GroupDocument::parse(&tech(
            "  groups:\n    3d:\n      aliases: [false, 2]\n  no_aliases: [1.0, true, c++]\n",
        ))
        .unwrap();
        let t = d.get(Namespace::Technology);
        assert_eq!(t.no_aliases, vec!["1.0", "true", "c++"]);
        assert_eq!(t.groups[0].canonical, "3d");
        assert_eq!(t.groups[0].aliases, vec!["false", "2"]);
        let again = GroupDocument::parse(&d.to_yaml()).unwrap();
        let mut norm = d.clone();
        norm.normalize();
        assert_eq!(again, norm);
    }

    #[test]
    fn rejects_bad_version() {
        assert!(has(&errs("version: 2\n"), "rule 2"));
        assert!(has(&errs("tags: {}\n"), "rule 2"));
    }

    #[test]
    fn rejects_unknown_namespace() {
        assert!(has(&errs("version: 1\nfoo: {}\n"), "rule 3"));
    }

    #[test]
    fn rejects_unknown_group_key() {
        let e = errs(&tech("  groups:\n    Git:\n      alias: [x]\n"));
        assert!(has(&e, "rule 3"));
        assert!(has(&errs(&tech("  other: []\n")), "rule 3"));
    }

    #[test]
    fn rejects_whitespace_term() {
        assert!(has(
            &errs(&tech("  no_aliases:\n    - \" Rust\"\n")),
            "rule 4"
        ));
        assert!(has(
            &errs(&tech("  groups:\n    Git:\n      aliases: [\"x \"]\n")),
            "rule 4"
        ));
    }

    #[test]
    fn rejects_empty_term() {
        assert!(has(&errs(&tech("  no_aliases:\n    - \"\"\n")), "rule 4"));
    }

    #[test]
    fn rejects_case_duplicate_canonical() {
        let e = errs(&tech("  groups:\n    Git: {}\n    git: {}\n"));
        assert!(has(&e, "rule 5"));
    }

    #[test]
    fn rejects_alias_owned_by_other_group() {
        let e = errs(&tech(
            "  groups:\n    A:\n      aliases: [x]\n    B:\n      aliases: [X]\n",
        ));
        assert!(has(&e, "rule 6"));
        let e = errs(&tech("  groups:\n    A: {}\n    B:\n      aliases: [a]\n"));
        assert!(has(&e, "rule 6"));
    }

    #[test]
    fn rejects_alias_equal_to_own_canonical() {
        let e = errs(&tech("  groups:\n    Git:\n      aliases: [git]\n"));
        assert!(has(&e, "rule 7"));
        assert!(has(&e, "delete"));
    }

    #[test]
    fn rejects_duplicate_alias_in_group() {
        let e = errs(&tech("  groups:\n    Git:\n      aliases: [a, A]\n"));
        assert!(has(&e, "rule 8"));
    }

    #[test]
    fn rejects_duplicate_no_aliases() {
        assert!(has(&errs(&tech("  no_aliases: [Rust, rust]\n")), "rule 8"));
    }

    #[test]
    fn rejects_no_aliases_overlapping_group() {
        let e = errs(&tech(
            "  groups:\n    Git:\n      aliases: [scm]\n  no_aliases: [git, SCM]\n",
        ));
        assert_eq!(e.iter().filter(|x| x.message.contains("rule 9")).count(), 2);
    }

    #[test]
    fn reports_all_errors() {
        let e = errs(&tech(
            "  groups:\n    Git:\n      aliases: [git]\n  no_aliases: [Rust, rust, git]\n",
        ));
        assert_eq!(e.len(), 3, "{e:?}");
    }

    #[test]
    fn same_term_allowed_across_namespaces() {
        let d = GroupDocument::parse(
            "version: 1\ntags:\n  groups:\n    git: {}\ntechnologies:\n  groups:\n    git: {}\n",
        )
        .unwrap();
        assert_eq!(d.get(Namespace::Tag).groups.len(), 1);
        assert_eq!(d.get(Namespace::Technology).groups.len(), 1);
    }

    #[test]
    fn display_omits_missing_parts() {
        let e = ValidationError {
            namespace: Some(Namespace::Tag),
            term: None,
            message: "m".into(),
        };
        assert_eq!(e.to_string(), "tags: m");
    }

    fn doc(body: &str) -> GroupDocument {
        GroupDocument::parse(&tech(body)).unwrap()
    }

    fn lines(a: &GroupDocument, b: &GroupDocument) -> String {
        render_diff(&diff(a, b))
    }

    #[test]
    fn diff_empty() {
        let a = doc("  groups:\n    Git:\n      aliases: [git scm]\n");
        assert!(diff(&a, &a).is_empty());
        assert_eq!(lines(&a, &a), "no changes\n");
    }

    #[test]
    fn diff_added_and_removed_group() {
        let a = doc("  groups:\n    Git:\n      aliases: []\n");
        let b = doc("  groups:\n    GitHub:\n      aliases: []\n");
        assert_eq!(
            lines(&a, &b),
            "- technologies: Git\n+ technologies: GitHub\n"
        );
    }

    #[test]
    fn diff_added_group_lists_aliases() {
        let a = doc("  groups: {}\n");
        let b = doc("  groups:\n    Git:\n      aliases: [scm, git scm]\n");
        assert_eq!(
            lines(&a, &b),
            "+ technologies: Git\n+ technologies: Git: alias git scm\n+ technologies: Git: alias scm\n"
        );
        assert_eq!(
            lines(&b, &a),
            "- technologies: Git\n- technologies: Git: alias git scm\n- technologies: Git: alias scm\n"
        );
    }

    #[test]
    fn diff_alias_add_remove() {
        let a = doc("  groups:\n    Git:\n      aliases: [old]\n");
        let b = doc("  groups:\n    Git:\n      aliases: [git scm]\n");
        assert_eq!(
            lines(&a, &b),
            "+ technologies: Git: alias git scm\n- technologies: Git: alias old\n"
        );
    }

    #[test]
    fn diff_display_only_change() {
        let a = doc("  groups:\n    Git:\n      aliases: [Scm]\n");
        let b = doc("  groups:\n    GIT:\n      aliases: [scm]\n");
        assert_eq!(
            lines(&a, &b),
            "~ technologies: Git -> GIT\n~ technologies: GIT: alias Scm -> scm\n"
        );
    }

    #[test]
    fn diff_canonical_rename_is_remove_plus_add() {
        let a = doc("  groups:\n    Git:\n      aliases: []\n");
        let b = doc("  groups:\n    Git SCM:\n      aliases: []\n");
        assert_eq!(
            lines(&a, &b),
            "- technologies: Git\n+ technologies: Git SCM\n"
        );
    }

    #[test]
    fn diff_ignores_no_aliases() {
        let a = doc("  no_aliases: [Rust]\n");
        let b = doc("  no_aliases: [Python]\n");
        assert!(diff(&a, &b).is_empty());
    }
}
