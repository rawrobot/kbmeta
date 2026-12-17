//! `mark-verified`: record that a person reviewed notes, as an OKF v0.2
//! `verified` event (§5.2): `verified: [{ by: human:<name>, at: <time> }]`.
//!
//! Run it on notes you have read and checked. The event is appended to the
//! frontmatter; nothing else in the note changes. A note that already has
//! an event by the same actor no older than `generated.at` is left alone,
//! so running the command twice adds nothing.

use crate::config::ConfigFile;
use crate::pipeline::collect_markdown;
use crate::pipeline::stage::split_frontmatter;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use clap::Args;
use serde_yaml::{Mapping, Value};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Args)]
pub struct MarkVerified {
    /// Notes to mark; folders are searched recursively for *.md
    #[arg(required = true)]
    paths: Vec<PathBuf>,

    /// Who reviewed, as `kind:name` (`human:alice`); a bare name means
    /// `human:<name>` [default: human:<git user.name>, else human:$USER]
    #[arg(long)]
    by: Option<String>,
}

/// What happened to one note.
#[derive(Debug, PartialEq)]
enum Outcome {
    Marked,
    AlreadyVerified,
}

impl MarkVerified {
    pub fn run(self, cfg: &ConfigFile) -> Result<()> {
        let by = match &self.by {
            Some(by) => actor(by),
            None => default_actor(&cfg.root)?,
        };
        let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        self.execute(&by, &at, &mut io::stdout())
    }

    /// Mark every note under `paths`; report each one and a count line.
    fn execute(self, by: &str, at: &str, out: &mut dyn Write) -> Result<()> {
        let (mut marked, mut already, mut failed) = (0, 0, 0);
        for root in &self.paths {
            if !root.exists() {
                writeln!(out, "error  {}: not found", root.display())?;
                failed += 1;
                continue;
            }
            for note in collect_markdown(root, &[]) {
                match mark(&note, by, at) {
                    Ok(Outcome::Marked) => {
                        marked += 1;
                        writeln!(out, "marked  {}", note.display())?;
                    }
                    Ok(Outcome::AlreadyVerified) => {
                        already += 1;
                        writeln!(out, "already  {}", note.display())?;
                    }
                    Err(e) => {
                        failed += 1;
                        writeln!(out, "error  {}: {e:#}", note.display())?;
                    }
                }
            }
        }
        writeln!(
            out,
            "{marked} marked verified by {by}, {already} already verified, {failed} failed"
        )?;
        if failed > 0 {
            bail!("{failed} note(s) could not be marked");
        }
        Ok(())
    }
}

/// `alice` -> `human:alice`; `agent:x` stays as given.
fn actor(by: &str) -> String {
    let by = by.trim();
    if by.contains(':') {
        by.to_string()
    } else {
        format!("human:{by}")
    }
}

/// `human:<git user.name>` in the KB root, else `human:$USER`.
fn default_actor(root: &Path) -> Result<String> {
    let git = Command::new("git")
        .args(["config", "user.name"])
        .current_dir(if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        })
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let name = git
        .filter(|n| !n.is_empty())
        .or_else(|| std::env::var("USER").ok().filter(|n| !n.is_empty()));
    match name {
        Some(name) => Ok(actor(&name)),
        None => bail!("cannot tell who is verifying: pass --by human:<name>"),
    }
}

/// Append a `{ by, at }` event to the note's `verified` list.
fn mark(path: &Path, by: &str, at: &str) -> Result<Outcome> {
    let text = fs::read_to_string(path).context("cannot read")?;
    let Some((fm, body)) = split_frontmatter(&text) else {
        bail!("no frontmatter");
    };
    let header: Mapping = serde_yaml::from_str(fm).context("invalid frontmatter")?;
    let event = || {
        Mapping::from_iter([
            (Value::from("by"), Value::from(by)),
            (Value::from("at"), Value::from(at)),
        ])
    };

    let new_fm = match header.get("verified") {
        // Common case: insert the key as text so the rest of the
        // frontmatter keeps its exact formatting.
        None => {
            let block = format!("verified:\n- by: {}\n  at: {at}\n", quote(by));
            match verified_insert_at(fm) {
                Some(i) => format!("{}{block}{}", &fm[..i], &fm[i..]),
                None if fm.is_empty() || fm.ends_with('\n') => format!("{fm}{block}"),
                None => format!("{fm}\n{block}"),
            }
        }
        Some(existing) => {
            let mut events = match existing {
                Value::Sequence(s) => s.clone(),
                Value::Mapping(_) => vec![existing.clone()], // OKF reads a bare mapping as one event
                Value::Null => vec![],
                _ => bail!("`verified` is not a list of {{ by, at }} events"),
            };
            if current_event_by(&header, &events, by) {
                return Ok(Outcome::AlreadyVerified);
            }
            events.push(Value::Mapping(event()));
            let mut header = header;
            header.insert("verified".into(), Value::Sequence(events));
            serde_yaml::to_string(&header)?
        }
    };
    fs::write(path, format!("---\n{new_fm}---\n{body}")).context("cannot write")?;
    Ok(Outcome::Marked)
}

/// Byte offset of the first top-level key that OKF orders after `verified`
/// (`sources`, or an `x-` extension key), so the inserted key lands in
/// canonical order (`okf lint` L2). `None`: append at the end.
fn verified_insert_at(fm: &str) -> Option<usize> {
    let mut offset = 0;
    for line in fm.split_inclusive('\n') {
        if line.starts_with("sources:") || line.starts_with("x-") {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

/// An event by `by` that is not older than `generated.at` (a review of the
/// current content). Unparsable times count as not current.
fn current_event_by(header: &Mapping, events: &[Value], by: &str) -> bool {
    let time = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
    };
    let generated = time(header.get("generated").and_then(|g| g.get("at")));
    events.iter().any(|e| {
        e.get("by").and_then(Value::as_str) == Some(by)
            && match (time(e.get("at")), generated) {
                (Some(at), Some(generated)) => at >= generated,
                (Some(_), None) => true,
                (None, _) => false,
            }
    })
}

/// `by` as a YAML scalar (quoted only if YAML needs it).
fn quote(by: &str) -> String {
    serde_yaml::to_string(by)
        .map(|s| s.trim_end().to_string())
        .unwrap_or_else(|_| format!("{by:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    const NOTE: &str = "---\ntype: Note\ntitle: A  b\ngenerated:\n  by: process:kb-meta\n  \
                        at: 2026-12-13T12:00:00Z\ntags:\n- shell\n---\n\n# A\n\nbody\n";

    fn run(paths: Vec<PathBuf>, at: &str) -> (Result<()>, String) {
        let cmd = MarkVerified { paths, by: None };
        let mut out = Vec::new();
        let r = cmd.execute("human:alice", at, &mut out);
        (r, String::from_utf8(out).unwrap())
    }

    #[test]
    fn appends_event_and_keeps_the_rest_byte_for_byte() {
        let tmp = TempDir::new("mv-append");
        let p = tmp.write("kb/a.md", NOTE);
        let (r, out) = run(vec![tmp.path().join("kb")], "2026-12-14T10:00:00Z");
        r.unwrap();
        assert!(out.ends_with("1 marked verified by human:alice, 0 already verified, 0 failed\n"));
        let text = fs::read_to_string(p).unwrap();
        let want = NOTE.replace(
            "- shell\n---",
            "- shell\nverified:\n- by: human:alice\n  at: 2026-12-14T10:00:00Z\n---",
        );
        assert_eq!(text, want);
    }

    #[test]
    fn inserts_before_sources_and_extension_keys() {
        let tmp = TempDir::new("mv-order");
        let tail = "sources:\n- resource: https://a.b\nx-source_hash: h\n---";
        let note = NOTE.replace("- shell\n---", &format!("- shell\n{tail}"));
        let p = tmp.write("a.md", &note);
        run(vec![p.clone()], "2026-12-14T10:00:00Z").0.unwrap();
        let want = note.replace(
            "- shell\nsources:",
            "- shell\nverified:\n- by: human:alice\n  at: 2026-12-14T10:00:00Z\nsources:",
        );
        assert_eq!(fs::read_to_string(p).unwrap(), want);
        // Extension key only: goes before it.
        assert_eq!(verified_insert_at("type: Note\nx-a: 1\n"), Some(11));
        assert_eq!(verified_insert_at("type: Note\n"), None);
    }

    #[test]
    fn second_run_adds_nothing() {
        let tmp = TempDir::new("mv-twice");
        let p = tmp.write("a.md", NOTE);
        run(vec![p.clone()], "2026-12-14T10:00:00Z").0.unwrap();
        let once = fs::read_to_string(&p).unwrap();
        let (r, out) = run(vec![p.clone()], "2026-12-15T10:00:00Z");
        r.unwrap();
        assert!(out.contains("already  "), "{out}");
        assert_eq!(fs::read_to_string(&p).unwrap(), once);
    }

    #[test]
    fn stale_review_gets_a_new_event() {
        let tmp = TempDir::new("mv-stale");
        let stale = NOTE.replace(
            "- shell\n---",
            "- shell\nverified:\n- by: human:alice\n  at: 2026-12-01T00:00:00Z\n---",
        );
        let p = tmp.write("a.md", &stale);
        run(vec![p.clone()], "2026-12-14T10:00:00Z").0.unwrap();
        let fm: Mapping = serde_yaml::from_str(
            split_frontmatter(&fs::read_to_string(&p).unwrap())
                .unwrap()
                .0,
        )
        .unwrap();
        let events = fm["verified"].as_sequence().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["at"], "2026-12-14T10:00:00Z");
    }

    #[test]
    fn note_without_frontmatter_fails_others_still_marked() {
        let tmp = TempDir::new("mv-bad");
        tmp.write("a.md", NOTE);
        tmp.write("b.md", "# no frontmatter\n");
        let (r, out) = run(vec![tmp.path().into()], "2026-12-14T10:00:00Z");
        assert!(r.is_err());
        assert!(out.contains("b.md: no frontmatter"), "{out}");
        assert!(out.contains("1 marked"), "{out}");
    }

    #[test]
    fn bare_name_means_human() {
        assert_eq!(actor("alice"), "human:alice");
        assert_eq!(actor("agent:bot"), "agent:bot");
    }
}
