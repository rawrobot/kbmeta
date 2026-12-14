//! Check a parsed reply against the vocabulary and turn it into changes.
//!
//! [`ApplyPlan::build`] validates every command before anything changes,
//! so a reply is applied whole or not at all. Commands are taken in a fixed
//! order whatever order the reply used: all `add`, then `alias`, then
//! `reject`, then `skip`. So `alias build-pipeline to ci-cd` works even when
//! the reply adds `ci-cd` further down.
//!
//! Terms are compared by [`tag_slug`], the rule the vocabulary lookup uses:
//! `SQLite` and `sqlite` are the same term.
//!
//! Errors (the plan is not built):
//!
//! * an `add` canonical not written as its own slug (`Rauc`), or empty;
//! * an `add` canonical that is an alias of another entry;
//! * an `add` of an existing canonical with a different kind;
//! * an `alias` whose target is neither in the vocabulary nor added;
//! * an alias (of `alias` or in `add.aliases`) owned by another entry;
//! * a term decided twice in the reply (any two actions, add aliases
//!   included);
//! * a `reject` of a term the vocabulary knows;
//! * an `add` or alias of a term already in `rejected:` (it would be
//!   dropped by classification forever; remove it from `rejected:` first).
//!
//! Not errors: an `add` of an existing canonical with the same kind merges
//! its aliases in; an alias that already is a spelling of its target
//! (`SQLITE` for `sqlite`, or a repeated spelling in the same reply) is
//! ignored with a note; rejecting an already rejected term is ignored.

use super::advice::{Advice, AdviceLine};
use crate::vocab::{Kind, Rejected, VocabEntry, VocabFile, tag_slug};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// One change the plan makes, or a note about a command that changes
/// nothing. Printed one per line by the command.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// New entry.
    Added {
        canonical: String,
        kind: Kind,
        aliases: Vec<String>,
    },
    /// `add` of an existing canonical: its new aliases join the entry.
    Merged {
        canonical: String,
        aliases: Vec<String>,
    },
    /// `term` joins entry `to` (a canonical slug).
    Aliased { term: String, to: String },
    /// `term` (a slug) goes to the rejected list.
    Rejected { term: String, reason: String },
    /// Undecided term, no change.
    Skipped { term: String },
    /// A command (or part of one) that changes nothing.
    Ignored { line: usize, why: String },
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Change::Added {
                canonical,
                kind,
                aliases,
            } if aliases.is_empty() => write!(f, "add {canonical} [{}]", kind.as_str()),
            Change::Added {
                canonical,
                kind,
                aliases,
            } => write!(
                f,
                "add {canonical} [{}] aliases: {}",
                kind.as_str(),
                aliases.join(", ")
            ),
            Change::Merged { canonical, aliases } => {
                write!(f, "merge into {canonical}: {}", aliases.join(", "))
            }
            Change::Aliased { term, to } => write!(f, "alias {term} to {to}"),
            Change::Rejected { term, reason } => write!(f, "reject {term} ({reason})"),
            Change::Skipped { term } => write!(f, "skip {term}"),
            Change::Ignored { line, why } => write!(f, "line {line}: ignored: {why}"),
        }
    }
}

/// The validated changes of one reply, in apply order.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ApplyPlan {
    pub changes: Vec<Change>,
}

impl ApplyPlan {
    /// Validate `advice` against `vocab`. On failure returns every error,
    /// sorted by line, each starting `line N: `.
    pub fn build(vocab: &VocabFile, advice: &[AdviceLine]) -> Result<ApplyPlan, Vec<String>> {
        let mut builder = Builder::new(vocab);
        // Fixed pass order: adds create the targets aliases point at.
        for pass in 0..4 {
            for item in advice {
                let order = match item.advice {
                    Advice::Add { .. } => 0,
                    Advice::Alias { .. } => 1,
                    Advice::Reject { .. } => 2,
                    Advice::Skip { .. } => 3,
                };
                if order == pass {
                    builder.take(item);
                }
            }
        }
        builder.finish()
    }

    /// Apply the changes to `vocab`. New entries are appended to `tags`
    /// (rendering groups them by kind).
    pub fn apply(&self, mut vocab: VocabFile) -> VocabFile {
        for change in &self.changes {
            match change {
                Change::Added {
                    canonical,
                    kind,
                    aliases,
                } => vocab.tags.push(VocabEntry {
                    canonical: canonical.clone(),
                    aliases: aliases.clone(),
                    kind: Some(*kind),
                    note: None,
                }),
                Change::Merged { canonical, aliases } => {
                    if let Some(entry) = entry_mut(&mut vocab, canonical) {
                        entry.aliases.extend(aliases.iter().cloned());
                    }
                }
                Change::Aliased { term, to } => {
                    if let Some(entry) = entry_mut(&mut vocab, to) {
                        entry.aliases.push(term.clone());
                    }
                }
                Change::Rejected { term, reason } => vocab.rejected.push(Rejected {
                    term: term.clone(),
                    reason: reason.clone(),
                }),
                Change::Skipped { .. } | Change::Ignored { .. } => {}
            }
        }
        vocab
    }

    /// `[VOCAB-APPLY] a added, b aliases, c rejected, d skipped, e ignored`.
    /// Aliases count `alias` commands plus aliases merged into existing
    /// entries; aliases of a new entry belong to its `add`.
    pub fn summary(&self) -> String {
        let (mut added, mut aliases, mut rejected, mut skipped, mut ignored) = (0, 0, 0, 0, 0);
        for change in &self.changes {
            match change {
                Change::Added { .. } => added += 1,
                Change::Merged { aliases: a, .. } => aliases += a.len(),
                Change::Aliased { .. } => aliases += 1,
                Change::Rejected { .. } => rejected += 1,
                Change::Skipped { .. } => skipped += 1,
                Change::Ignored { .. } => ignored += 1,
            }
        }
        format!(
            "[VOCAB-APPLY] {added} added, {aliases} aliases, {rejected} rejected, \
             {skipped} skipped, {ignored} ignored"
        )
    }
}

/// The entry whose canonical has slug `canonical`.
fn entry_mut<'a>(vocab: &'a mut VocabFile, canonical: &str) -> Option<&'a mut VocabEntry> {
    vocab
        .tags
        .iter_mut()
        .find(|e| tag_slug(&e.canonical) == canonical)
}

/// Validation state while the commands are taken one by one.
struct Builder {
    /// Slug of every known spelling (vocabulary plus accepted commands) ->
    /// canonical slug of the entry owning it. First entry wins, as in
    /// [`crate::vocab::CompiledVocab`].
    owner: HashMap<String, String>,
    /// Canonical slug -> kind.
    kinds: HashMap<String, Option<Kind>>,
    /// Term slug -> reply line that decided it.
    decided: HashMap<String, usize>,
    /// Slugs already in the vocabulary's `rejected:` list.
    rejected: HashSet<String>,
    changes: Vec<Change>,
    errors: Vec<(usize, String)>,
}

impl Builder {
    fn new(vocab: &VocabFile) -> Self {
        let mut owner = HashMap::new();
        let mut kinds = HashMap::new();
        for entry in &vocab.tags {
            let canon = tag_slug(&entry.canonical);
            if canon.is_empty() {
                continue;
            }
            kinds.entry(canon.clone()).or_insert(entry.kind);
            for spelling in std::iter::once(&entry.canonical).chain(&entry.aliases) {
                let slug = tag_slug(spelling);
                if !slug.is_empty() {
                    owner.entry(slug).or_insert_with(|| canon.clone());
                }
            }
        }
        Self {
            owner,
            kinds,
            decided: HashMap::new(),
            rejected: vocab.rejected.iter().map(|r| tag_slug(&r.term)).collect(),
            changes: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn error(&mut self, line: usize, message: String) {
        self.errors.push((line, format!("line {line}: {message}")));
    }

    /// Slug of `term`, recorded as decided on `line`. `None` (with an
    /// error) if it slugs to nothing or was decided before.
    fn decide(&mut self, term: &str, line: usize) -> Option<String> {
        let slug = tag_slug(term);
        if slug.is_empty() {
            self.error(line, format!("`{term}` has no usable characters"));
            return None;
        }
        if let Some(first) = self.decided.get(&slug) {
            let first = *first;
            self.error(
                line,
                format!("`{term}` was already decided on line {first}"),
            );
            return None;
        }
        self.decided.insert(slug.clone(), line);
        Some(slug)
    }

    fn take(&mut self, item: &AdviceLine) {
        let line = item.line;
        match &item.advice {
            Advice::Add {
                canonical,
                kind,
                aliases,
            } => self.add(line, canonical.trim(), *kind, aliases),
            Advice::Alias { term, to } => self.alias(line, term.trim(), to.trim()),
            Advice::Reject { term, reason } => self.reject(line, term.trim(), reason.trim()),
            Advice::Skip { term } => {
                if let Some(slug) = self.decide(term, line) {
                    self.changes.push(Change::Skipped { term: slug });
                }
            }
        }
    }

    fn add(&mut self, line: usize, canonical: &str, kind: Kind, aliases: &[String]) {
        let Some(slug) = self.decide(canonical, line) else {
            return;
        };
        if slug != canonical {
            self.error(
                line,
                format!("canonical `{canonical}` must be written `{slug}`"),
            );
            return;
        }
        if self.rejected.contains(&slug) {
            self.error(
                line,
                format!("`{slug}` is rejected; remove it from `rejected:` first"),
            );
            return;
        }
        let existing = match self.owner.get(&slug) {
            Some(owner) if *owner != slug => {
                let owner = owner.clone();
                self.error(line, format!("`{slug}` is already an alias of `{owner}`"));
                return;
            }
            Some(_) => {
                let have = self.kinds.get(&slug).copied().flatten();
                if have != Some(kind) {
                    let have = have.map_or("none", Kind::as_str);
                    self.error(
                        line,
                        format!("`{slug}` exists with kind {have}, not {}", kind.as_str()),
                    );
                    return;
                }
                true
            }
            None => {
                self.owner.insert(slug.clone(), slug.clone());
                self.kinds.insert(slug.clone(), Some(kind));
                false
            }
        };
        let mut kept = Vec::new();
        for alias in aliases {
            let alias = alias.trim();
            if tag_slug(alias) == slug {
                self.changes.push(Change::Ignored {
                    line,
                    why: format!("alias `{alias}` is spelled like `{slug}`"),
                });
                continue;
            }
            if self.attach(line, alias, &slug) {
                kept.push(alias.to_string());
            }
        }
        self.changes.push(if existing {
            Change::Merged {
                canonical: slug,
                aliases: kept,
            }
        } else {
            Change::Added {
                canonical: slug,
                kind,
                aliases: kept,
            }
        });
    }

    /// Make `alias` a spelling of entry `target`. True if it is new;
    /// false if it was already a spelling of `target` (noted as ignored)
    /// or is invalid (error recorded).
    fn attach(&mut self, line: usize, alias: &str, target: &str) -> bool {
        // Checked before `decide`: repeating a spelling of the same target
        // (in the vocabulary or earlier in the reply) is harmless.
        if self
            .owner
            .get(&tag_slug(alias))
            .is_some_and(|o| o == target)
        {
            self.changes.push(Change::Ignored {
                line,
                why: format!("`{alias}` already is a spelling of `{target}`"),
            });
            return false;
        }
        let Some(slug) = self.decide(alias, line) else {
            return false;
        };
        if self.rejected.contains(&slug) {
            self.error(
                line,
                format!("`{alias}` is rejected; remove it from `rejected:` first"),
            );
            return false;
        }
        match self.owner.get(&slug) {
            Some(owner) if owner == target => {
                self.changes.push(Change::Ignored {
                    line,
                    why: format!("`{alias}` already is a spelling of `{target}`"),
                });
                false
            }
            Some(owner) => {
                let owner = owner.clone();
                self.error(line, format!("`{alias}` already belongs to `{owner}`"));
                false
            }
            None => {
                self.owner.insert(slug, target.to_string());
                true
            }
        }
    }

    fn alias(&mut self, line: usize, term: &str, to: &str) {
        let Some(target) = self.owner.get(&tag_slug(to)).cloned() else {
            self.error(
                line,
                format!("alias target `{to}` is not in the vocabulary"),
            );
            return;
        };
        if self.attach(line, term, &target) {
            self.changes.push(Change::Aliased {
                term: term.to_string(),
                to: target,
            });
        }
    }

    fn reject(&mut self, line: usize, term: &str, reason: &str) {
        let Some(slug) = self.decide(term, line) else {
            return;
        };
        if let Some(owner) = self.owner.get(&slug) {
            let owner = owner.clone();
            self.error(
                line,
                format!("cannot reject `{term}`: it is a spelling of `{owner}`"),
            );
            return;
        }
        if self.rejected.contains(&slug) {
            self.changes.push(Change::Ignored {
                line,
                why: format!("`{slug}` is already rejected"),
            });
            return;
        }
        self.changes.push(Change::Rejected {
            term: slug,
            reason: reason.to_string(),
        });
    }

    fn finish(mut self) -> Result<ApplyPlan, Vec<String>> {
        if self.errors.is_empty() {
            Ok(ApplyPlan {
                changes: self.changes,
            })
        } else {
            self.errors.sort_by_key(|(line, _)| *line);
            Err(self.errors.into_iter().map(|(_, e)| e).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::apply::advice::parse_reply;

    const VOCAB: &str = "
tags:
  - canonical: rust
    kind: language
    aliases: [rs]
  - canonical: sqlite
    kind: tool
    aliases: [SQLite]
";

    fn vocab() -> VocabFile {
        serde_yaml::from_str(VOCAB).unwrap()
    }

    fn build(reply: &str) -> Result<ApplyPlan, Vec<String>> {
        ApplyPlan::build(&vocab(), &parse_reply(reply).unwrap())
    }

    fn applied(reply: &str) -> VocabFile {
        build(reply).unwrap().apply(vocab())
    }

    fn assert_error(reply: &str, line: usize) -> String {
        let errors = build(reply).expect_err("must fail");
        let joined = errors.join("\n");
        assert!(
            errors
                .iter()
                .any(|e| e.starts_with(&format!("line {line}: "))),
            "{joined}"
        );
        joined
    }

    #[test]
    fn alias_before_add_works() {
        let v = applied(
            "{action: alias, term: build-pipeline, to: ci-cd}\n\
             {action: add, canonical: ci-cd, kind: topic}",
        );
        let c = v.compile();
        assert_eq!(c.resolve("build-pipeline"), Some("ci-cd"));
        assert_eq!(c.resolve("ci-cd"), Some("ci-cd"));
    }

    #[test]
    fn add_new_entry_with_aliases() {
        let plan =
            build("{action: add, canonical: rauc, kind: tool, aliases: [rauc-daemon]}").unwrap();
        assert_eq!(
            plan.summary(),
            "[VOCAB-APPLY] 1 added, 0 aliases, 0 rejected, 0 skipped, 0 ignored"
        );
        let v = plan.apply(vocab());
        let rauc = v.tags.iter().find(|e| e.canonical == "rauc").unwrap();
        assert_eq!(rauc.kind, Some(Kind::Tool));
        assert_eq!(rauc.aliases, ["rauc-daemon"]);
    }

    #[test]
    fn add_existing_same_kind_merges() {
        let plan =
            build("{action: add, canonical: sqlite, kind: tool, aliases: [sqlite3]}").unwrap();
        assert!(matches!(plan.changes[0], Change::Merged { .. }), "{plan:?}");
        assert_eq!(
            plan.summary(),
            "[VOCAB-APPLY] 0 added, 1 aliases, 0 rejected, 0 skipped, 0 ignored"
        );
        let v = plan.apply(vocab());
        assert_eq!(v.tags[1].aliases, ["SQLite", "sqlite3"]);
    }

    #[test]
    fn case_only_alias_ignored() {
        let plan = build("{action: alias, term: SQLITE, to: sqlite}").unwrap();
        assert!(
            matches!(plan.changes[0], Change::Ignored { line: 1, .. }),
            "{plan:?}"
        );
        assert_eq!(plan.apply(vocab()), vocab());
    }

    #[test]
    fn bad_slug() {
        let e = assert_error("{action: add, canonical: Rauc, kind: tool}", 1);
        assert!(e.contains("rauc"), "{e}");
        assert_error("{action: add, canonical: '!!!', kind: tool}", 1);
    }

    #[test]
    fn kind_conflict() {
        assert_error("{action: add, canonical: sqlite, kind: language}", 1);
    }

    #[test]
    fn canonical_is_alias() {
        assert_error("{action: add, canonical: rs, kind: language}", 1);
    }

    #[test]
    fn alias_unknown_target() {
        assert_error("{action: alias, term: x, to: nope}", 1);
    }

    #[test]
    fn alias_owned_elsewhere() {
        assert_error("{action: alias, term: rs, to: sqlite}", 1);
        assert_error(
            "{action: add, canonical: oxide, kind: topic, aliases: [rs]}",
            1,
        );
    }

    #[test]
    fn decided_twice() {
        let e = assert_error(
            "{action: add, canonical: a, kind: topic, aliases: [b]}\n\
             {action: reject, term: b, reason: generic}",
            2,
        );
        assert!(e.contains("line 1"), "names the first decision: {e}");
        assert_error("{action: skip, term: x}\n{action: skip, term: X}", 2);
    }

    #[test]
    fn reject_known() {
        assert_error("{action: reject, term: rs, reason: generic}", 1);
    }

    #[test]
    fn reject_adds_slugged_term() {
        let v = applied("{action: reject, term: Catch Unwind, reason: identifier}");
        assert_eq!(
            v.rejected,
            [Rejected {
                term: "catch-unwind".into(),
                reason: "identifier".into(),
            }]
        );
    }

    #[test]
    fn errors_collected_not_first_only() {
        let errors = build(
            "{action: alias, term: x, to: nope}\n\
             {action: add, canonical: Bad, kind: topic}",
        )
        .unwrap_err();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors[0].starts_with("line 1: "),
            "sorted by line: {errors:?}"
        );
    }

    #[test]
    fn skip_counts_and_changes_nothing() {
        let plan = build("{action: skip, term: x}").unwrap();
        assert_eq!(
            plan.summary(),
            "[VOCAB-APPLY] 0 added, 0 aliases, 0 rejected, 1 skipped, 0 ignored"
        );
        assert_eq!(plan.apply(vocab()), vocab());
    }

    #[test]
    fn add_or_alias_of_rejected_term_is_error() {
        let mut v = vocab();
        v.rejected.push(Rejected {
            term: "component".into(),
            reason: "generic".into(),
        });
        let try_build =
            |reply: &str| ApplyPlan::build(&v, &parse_reply(reply).unwrap()).map(|p| p.changes);
        let e = try_build("{action: add, canonical: component, kind: concept}").unwrap_err();
        assert!(e[0].contains("rejected"), "{e:?}");
        assert!(try_build("{action: alias, term: Component, to: rust}").is_err());
        assert!(
            try_build("{action: add, canonical: x, kind: topic, aliases: [component]}").is_err()
        );
        // Rejecting it again changes nothing.
        let changes = try_build("{action: reject, term: component, reason: generic}").unwrap();
        assert!(matches!(changes[0], Change::Ignored { .. }), "{changes:?}");
    }

    #[test]
    fn repeated_spelling_of_same_target_is_ignored() {
        let plan = build(
            "{action: add, canonical: rauc, kind: tool, aliases: [Rauc-Daemon, rauc-daemon]}\n\
             {action: add, canonical: sqlite, kind: tool}\n\
             {action: alias, term: SQLITE, to: sqlite}",
        )
        .unwrap();
        let v = plan.apply(vocab());
        let rauc = v.tags.iter().find(|e| e.canonical == "rauc").unwrap();
        assert_eq!(rauc.aliases, ["Rauc-Daemon"]);
        assert_eq!(v.tags[1].aliases, ["SQLite"]);
    }

    #[test]
    fn third_luna_reply() {
        let reply = "\
{action: add, canonical: command-line, kind: topic, aliases: [cli-tools]}
{action: add, canonical: rauc, kind: tool, aliases: [rauc-daemon]}
{action: reject, term: component, reason: generic}";
        let plan = build(reply).unwrap();
        assert_eq!(
            plan.summary(),
            "[VOCAB-APPLY] 2 added, 0 aliases, 1 rejected, 0 skipped, 0 ignored"
        );
        let c = plan.apply(vocab()).compile();
        assert_eq!(c.resolve("cli-tools"), Some("command-line"));
        assert!(c.is_rejected("component"));
    }
}
