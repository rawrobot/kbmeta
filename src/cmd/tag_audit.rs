//! `tag-audit`: build a request asking a powerful LLM for vocabulary advice
//! on the candidates collected in the review queue.

use crate::config::{ConfigFile, defaults, pick};
use crate::vocab::VocabFile;
use crate::vocab::tag_audit::queue::ReviewQueue;
use crate::vocab::tag_audit::request::ReviewRequest;
use crate::vocab::tag_audit::table::CandidateTable;
use anyhow::{Context, Result, bail};
use clap::Args;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Args)]
pub struct TagAudit {
    /// Review queue to read [config: paths.queue; default: .kb-meta/vocab/new_terms.jsonl]
    #[arg(long)]
    queue: Option<PathBuf>,

    /// Review the notes under this folder instead of the queue: their
    /// `x-candidates` and the tags the vocabulary does not know
    #[arg(long, conflicts_with = "queue")]
    from: Option<PathBuf>,

    /// Character budget for the whole request; 0 = unlimited
    /// [config: tag_audit.max_chars; default: 30000]
    #[arg(long)]
    max_chars: Option<usize>,

    /// Rules template placed at the top of the request
    /// [config: tag_audit.prompt; default: .kb-meta/vocab/tag_audit_prompt.md]
    #[arg(short, long)]
    prompt: Option<PathBuf>,

    /// Where to write the request
    /// [config: tag_audit.output; default: .kb-meta/vocab/tag_audit_request.md]
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Print the request to stdout instead of writing the output file
    #[arg(long)]
    dump: bool,
}

impl TagAudit {
    pub fn run(self, vocab: VocabFile, cfg: &ConfigFile) -> Result<()> {
        self.execute(&vocab, cfg, &mut io::stdout(), &mut io::stderr())
    }

    /// The command with its output streams injected (testable). The request
    /// goes to `out` with `--dump`, else to the output file; the stats line
    /// always goes to `log`.
    fn execute(
        self,
        vocab: &VocabFile,
        cfg: &ConfigFile,
        out: &mut dyn Write,
        log: &mut dyn Write,
    ) -> Result<()> {
        let queue_path = pick(self.queue, cfg.paths.queue.clone(), cfg.at(defaults::QUEUE));
        let max_chars = pick(
            self.max_chars,
            cfg.tag_audit.max_chars,
            defaults::TAG_AUDIT_MAX_CHARS,
        );
        let prompt = pick(
            self.prompt,
            cfg.tag_audit.prompt.clone(),
            cfg.at(defaults::TAG_AUDIT_PROMPT),
        );
        let output = pick(
            self.output,
            cfg.tag_audit.output.clone(),
            cfg.at(defaults::TAG_AUDIT_OUTPUT),
        );

        let compiled = vocab.compile();
        let (queue, unit) = match &self.from {
            Some(dir) if !dir.is_dir() => bail!("--from {:?} is not a folder", dir),
            Some(dir) => (ReviewQueue::from_notes(dir, &compiled), "notes"),
            None => (ReviewQueue::load(&queue_path, &compiled)?, "queue lines"),
        };
        let table = CandidateTable::build(&queue, vocab);
        if table.rows.is_empty() {
            writeln!(log, "Nothing to review.")?;
            return Ok(());
        }
        let rules =
            fs::read_to_string(&prompt).with_context(|| format!("Failed to read {:?}", prompt))?;
        let request = ReviewRequest::build(&rules, vocab, &table, max_chars);

        if self.dump {
            out.write_all(request.text.as_bytes())?;
        } else {
            if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
                fs::create_dir_all(dir)?;
            }
            fs::write(&output, &request.text)
                .with_context(|| format!("Failed to write {:?}", output))?;
            writeln!(log, "Request written to {}", output.display())?;
        }
        writeln!(
            log,
            "{}",
            stats_line(&queue, unit, &table, &request, max_chars)
        )?;
        if request.over_budget {
            writeln!(
                log,
                "warning: rules, vocabulary and reply format alone exceed {max_chars} chars; \
                 no candidates fit (raise --max-chars)"
            )?;
        }
        Ok(())
    }
}

/// `[TAG-AUDIT] 7 queue lines, 6 documents, 42 terms, 28.1k/30k chars, ...`
fn stats_line(
    queue: &ReviewQueue,
    unit: &str,
    table: &CandidateTable,
    request: &ReviewRequest,
    max_chars: usize,
) -> String {
    let chars = request.text.chars().count();
    let budget = if max_chars == 0 {
        "unlimited".to_string()
    } else {
        format!("{}k", kilo(max_chars))
    };
    let mut line = format!(
        "[TAG-AUDIT] {} {unit}, {} documents, {} terms, {}k/{} chars, {} omitted, {} superseded line(s)",
        queue.lines,
        table.documents.len(),
        request.rows_total,
        kilo(chars),
        budget,
        request.rows_total - request.rows_shown,
        queue.superseded,
    );
    if !queue.bad_lines.is_empty() {
        line.push_str(&format!(", {} bad line(s)", queue.bad_lines.len()));
    }
    line
}

/// `28123` -> `28.1`; whole thousands without decimals (`30000` -> `30`).
fn kilo(n: usize) -> String {
    let k = n as f64 / 1000.0;
    if n.is_multiple_of(1000) {
        format!("{}", n / 1000)
    } else {
        format!("{k:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::TempDir;

    const LINE: &str = r#"{"source_hash":"h","note":"n.md","title":"T","description":"D","candidates":["actor-model"]}"#;

    fn cmd(tmp: &TempDir, dump: bool) -> TagAudit {
        TagAudit {
            queue: Some(tmp.write("q.jsonl", &format!("{LINE}\n"))),
            from: None,
            max_chars: None,
            prompt: Some(tmp.write("rules.md", "# Rules")),
            output: Some(tmp.path().join("out/request.md")),
            dump,
        }
    }

    fn run(c: TagAudit) -> (String, String) {
        let (mut out, mut log) = (Vec::new(), Vec::new());
        c.execute(
            &VocabFile::default(),
            &ConfigFile::default(),
            &mut out,
            &mut log,
        )
        .unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(log).unwrap(),
        )
    }

    #[test]
    fn dump_writes_no_file() {
        let tmp = TempDir::new("audit-dump");
        let (out, log) = run(cmd(&tmp, true));
        assert!(out.starts_with("# Rules"), "{out}");
        assert!(out.contains("actor-model:1 [1]"), "{out}");
        assert!(!tmp.path().join("out/request.md").exists());
        assert!(
            log.contains("[TAG-AUDIT] 1 queue lines, 1 documents, 1 terms"),
            "{log}"
        );
        assert!(
            log.contains("/30k chars, 0 omitted, 0 superseded line(s)"),
            "{log}"
        );
    }

    #[test]
    fn writes_output_file() {
        let tmp = TempDir::new("audit-write");
        let (out, log) = run(cmd(&tmp, false));
        assert!(out.is_empty());
        let written = fs::read_to_string(tmp.path().join("out/request.md")).unwrap();
        assert!(written.contains("actor-model"));
        assert!(log.contains("Request written to"), "{log}");
    }

    #[test]
    fn empty_queue_writes_nothing() {
        let tmp = TempDir::new("audit-empty");
        let mut c = cmd(&tmp, false);
        c.queue = Some(tmp.write("empty.jsonl", "\n"));
        let (out, log) = run(c);
        assert!(out.is_empty());
        assert_eq!(log, "Nothing to review.\n");
        assert!(!tmp.path().join("out/request.md").exists());
    }

    #[test]
    fn config_keys_used_when_no_flags() {
        let tmp = TempDir::new("audit-cfg");
        tmp.write("q.jsonl", &format!("{LINE}\n"));
        tmp.write("rules.md", "# File rules");
        let cfg = ConfigFile::parse(
            "[paths]\nqueue = \"q.jsonl\"\n\
             [tag_audit]\nmax_chars = 9000\nprompt = \"rules.md\"\noutput = \"o/r.md\"\n",
            tmp.path(),
        )
        .unwrap();
        let c = TagAudit {
            queue: None,
            from: None,
            max_chars: None,
            prompt: None,
            output: None,
            dump: false,
        };
        let mut log = Vec::new();
        c.execute(&VocabFile::default(), &cfg, &mut Vec::new(), &mut log)
            .unwrap();
        let log = String::from_utf8(log).unwrap();
        let written = fs::read_to_string(tmp.path().join("o/r.md")).unwrap();
        assert!(written.starts_with("# File rules"), "{written}");
        assert!(log.contains("/9k chars"), "{log}");
    }

    #[test]
    fn from_reviews_note_candidates_and_unknown_tags() {
        let tmp = TempDir::new("audit-from");
        tmp.write(
            "kb/a.md",
            "---\ntitle: A\ndescription: D\ntags: [sqlite3, Free Form]\nx-candidates: [actor-model]\n---\nbody",
        );
        tmp.write("kb/b.md", "---\ntitle: B\ntags: [sqlite]\n---\n");
        tmp.write("kb/index.md", "# no frontmatter\n");
        let vocab: VocabFile =
            serde_yaml::from_str("tags:\n  - canonical: sqlite\n    aliases: [sqlite3]\n").unwrap();
        let mut c = cmd(&tmp, true);
        c.queue = None;
        c.from = Some(tmp.path().join("kb"));
        let (mut out, mut log) = (Vec::new(), Vec::new());
        c.execute(&vocab, &ConfigFile::default(), &mut out, &mut log)
            .unwrap();
        let (out, log) = (
            String::from_utf8(out).unwrap(),
            String::from_utf8(log).unwrap(),
        );
        assert!(out.contains("actor-model:1 [1]"), "{out}");
        assert!(out.contains("free-form:1 [1]"), "{out}");
        assert!(
            !out.contains("sqlite3:"),
            "known alias is not reviewed: {out}"
        );
        // b.md has only known tags: not a document of the review.
        assert!(
            log.contains("[TAG-AUDIT] 2 notes, 1 documents, 2 terms"),
            "{log}"
        );
    }

    #[test]
    fn from_must_be_a_folder() {
        let tmp = TempDir::new("audit-from-bad");
        let mut c = cmd(&tmp, true);
        c.queue = None;
        c.from = Some(tmp.path().join("missing"));
        let r = c.execute(
            &VocabFile::default(),
            &ConfigFile::default(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        assert!(r.unwrap_err().to_string().contains("is not a folder"));
    }

    #[test]
    fn kilo_formats() {
        assert_eq!(kilo(30000), "30");
        assert_eq!(kilo(28123), "28.1");
        assert_eq!(kilo(500), "0.5");
    }
}
