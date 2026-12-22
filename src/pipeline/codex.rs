//! `codex` engine: ask the Codex CLI (`codex exec`) for metadata instead of
//! llama-server. Spike: one `codex exec` process per note.
//!
//! The JSON schema is passed with `--output-schema`, so the answer has the
//! same guaranteed shape as llama-server's grammar-constrained reply. Codex
//! runs read-only (`-s read-only`), without saving a session (`--ephemeral`),
//! in a scratch folder holding only the schema and the answer file.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// Marks where the note starts after the system prompt in codex's input.
const DOC_MARKER: &str = "\n\n--- DOCUMENT ---\n";

pub struct Codex {
    /// `-m` for codex; `None` = codex's own default model.
    model: Option<String>,
}

impl Codex {
    pub fn new(model: Option<String>) -> Self {
        Self { model }
    }

    /// Arguments of `codex exec`, working in `dir` (schema and answer file).
    fn args(&self, dir: &Path) -> Vec<String> {
        let mut args: Vec<String> = [
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "--color",
            "never",
        ]
        .map(String::from)
        .to_vec();
        args.push("-C".into());
        args.push(dir.display().to_string());
        args.push("--output-schema".into());
        args.push(dir.join("schema.json").display().to_string());
        args.push("-o".into());
        args.push(dir.join("answer.json").display().to_string());
        if let Some(m) = &self.model {
            args.push("-m".into());
            args.push(m.clone());
        }
        args.push("-".into()); // prompt from stdin
        args
    }

    /// The text codex reads on stdin: instructions, then the note.
    fn input(system_prompt: &str, document: &str) -> String {
        format!("{system_prompt}{DOC_MARKER}{document}")
    }

    /// Run `codex exec` once and return its final answer (JSON text).
    pub fn generate_metadata(
        &self,
        system_prompt: &str,
        document: &str,
        schema: &Value,
    ) -> Result<String> {
        let dir = scratch_dir("codex")?;
        let result = self.call(&dir, system_prompt, document, schema);
        let _ = fs::remove_dir_all(&dir);
        result
    }

    fn call(
        &self,
        dir: &Path,
        system_prompt: &str,
        document: &str,
        schema: &Value,
    ) -> Result<String> {
        fs::write(dir.join("schema.json"), serde_json::to_string(schema)?)?;
        let mut child = Command::new("codex")
            .args(self.args(dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Failed to start codex (is it installed and on PATH?)")?;
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(Self::input(system_prompt, document).as_bytes())
            .context("Failed to send the note to codex")?;
        let out = child.wait_with_output().context("codex did not finish")?;
        if !out.status.success() {
            bail!("codex exited with {}: {}", out.status, stderr_tail(&out.stderr));
        }
        let answer = dir.join("answer.json");
        fs::read_to_string(&answer).with_context(|| format!("codex wrote no answer {:?}", answer))
    }
}

/// The last 5 lines of a CLI tool's stderr, joined with ` | `, for errors.
pub(super) fn stderr_tail(stderr: &[u8]) -> String {
    let err = String::from_utf8_lossy(stderr);
    let tail: Vec<&str> = err.lines().rev().take(5).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    tail.join(" | ")
}

/// A fresh, empty folder under the system temp dir, unique per call;
/// `tool` names the CLI it is for (`kb-meta-<tool>-<pid>-<n>`).
pub(super) fn scratch_dir(tool: &str) -> Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "kb-meta-{tool}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {:?}", dir))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_are_read_only_ephemeral_with_schema_and_answer_file() {
        let a = Codex::new(None).args(Path::new("/t"));
        let s = a.join(" ");
        assert!(
            s.starts_with("exec --ephemeral --skip-git-repo-check -s read-only"),
            "{s}"
        );
        assert!(
            s.contains("-C /t --output-schema /t/schema.json -o /t/answer.json"),
            "{s}"
        );
        assert!(!a.contains(&"-m".to_string()));
        assert_eq!(a.last().unwrap(), "-");
        let a = Codex::new(Some("gpt-x".into())).args(Path::new("/t"));
        assert!(a.join(" ").ends_with("-m gpt-x -"));
    }

    #[test]
    fn input_is_prompt_then_marked_document() {
        assert_eq!(Codex::input("P", "D"), "P\n\n--- DOCUMENT ---\nD");
    }
}
