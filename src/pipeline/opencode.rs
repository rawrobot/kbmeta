//! `opencode` engine: ask the opencode CLI (`opencode run`) for metadata,
//! e.g. with a free model (`-m opencode/deepseek-v4.1-flash-free`). One
//! `opencode run` process per note, like the `codex` engine.
//!
//! opencode has no output-schema option, so the schema goes into the prompt
//! and the answer's shape is checked only when it is parsed. opencode runs
//! with its read-only `plan` agent (`--agent plan`, no `--auto`), keeps its
//! session out of the session list (`--archived`), and works in an empty
//! scratch folder. The prompt goes on stdin (no argv size limit); the answer
//! is stdout, which holds only the model's reply (the banner goes to stderr).

use super::codex::{scratch_dir, stderr_tail};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

/// Marks where the note starts after the instructions (same as codex).
const DOC_MARKER: &str = "\n\n--- DOCUMENT ---\n";

pub struct OpenCode {
    /// `-m provider/model` for opencode; `None` = opencode's own default.
    model: Option<String>,
}

impl OpenCode {
    pub fn new(model: Option<String>) -> Self {
        Self { model }
    }

    /// Arguments of `opencode`; the prompt comes from stdin.
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = ["run", "--archived", "--agent", "plan"]
            .map(String::from)
            .to_vec();
        if let Some(m) = &self.model {
            args.push("-m".into());
            args.push(m.clone());
        }
        args
    }

    /// The text opencode reads on stdin: instructions, the schema the answer
    /// must follow, then the note.
    fn input(system_prompt: &str, document: &str, schema: &Value) -> String {
        format!(
            "{system_prompt}\n\nAnswer with only the JSON object matching this JSON schema: \
             no prose, no code fence, do not use tools.\n{schema}{DOC_MARKER}{document}"
        )
    }

    /// Run `opencode run` once and return its answer (JSON text).
    pub fn generate_metadata(
        &self,
        system_prompt: &str,
        document: &str,
        schema: &Value,
    ) -> Result<String> {
        let dir = scratch_dir("opencode")?;
        let result = (|| {
            let mut child = Command::new("opencode")
                .args(self.args())
                .current_dir(&dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("Failed to start opencode (is it installed and on PATH?)")?;
            child
                .stdin
                .take()
                .expect("stdin is piped")
                .write_all(Self::input(system_prompt, document, schema).as_bytes())
                .context("Failed to send the note to opencode")?;
            let out = child.wait_with_output().context("opencode did not finish")?;
            if !out.status.success() {
                bail!(
                    "opencode exited with {}: {}",
                    out.status,
                    stderr_tail(&out.stderr)
                );
            }
            answer_from(&out.stdout, &out.stderr)
        })();
        let _ = fs::remove_dir_all(&dir);
        result
    }
}

/// opencode's answer from its stdout; an empty answer (e.g. unknown model,
/// exit status still 0) is an error carrying the stderr tail.
fn answer_from(stdout: &[u8], stderr: &[u8]) -> Result<String> {
    let answer = String::from_utf8_lossy(stdout).into_owned();
    if answer.trim().is_empty() {
        bail!("opencode gave no answer: {}", stderr_tail(stderr));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_are_archived_read_only_agent_model_only_when_given() {
        assert_eq!(
            OpenCode::new(None).args(),
            ["run", "--archived", "--agent", "plan"]
        );
        assert_eq!(
            OpenCode::new(Some("opencode/x-free".into())).args(),
            ["run", "--archived", "--agent", "plan", "-m", "opencode/x-free"]
        );
    }

    #[test]
    fn input_has_prompt_schema_rule_then_marked_document() {
        let s = OpenCode::input("P", "D", &serde_json::json!({"type": "object"}));
        assert!(s.starts_with("P\n"), "{s}");
        assert!(s.contains(r#"{"type":"object"}"#), "{s}");
        assert!(s.contains("only the JSON object"), "{s}");
        assert!(s.ends_with("\n\n--- DOCUMENT ---\nD"), "{s}");
    }

    #[test]
    fn empty_stdout_is_no_answer_error_with_stderr_tail() {
        let err = answer_from(b"  \n", b"line1\nModel not found")
            .unwrap_err()
            .to_string();
        assert!(err.contains("opencode gave no answer"), "{err}");
        assert!(err.contains("Model not found"), "{err}");
        assert_eq!(answer_from(b"{\"a\":1}\n", b"").unwrap(), "{\"a\":1}\n");
    }
}
