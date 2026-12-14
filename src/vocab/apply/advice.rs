//! Parse a tag-audit reply into typed commands.
//!
//! The reply format asks for one YAML flow map per line, as list items:
//!
//! ```yaml
//! - {action: add, canonical: systemd, kind: tool, aliases: [systemd-service]}
//! ```
//!
//! LLMs drop the list dashes now and then, wrap the reply in a code fence,
//! or add blank lines, so the reply is not parsed as one YAML document but
//! line by line. Every line that is not blank, a fence or a `#` comment
//! must be one command; anything else is an error naming the line.

use crate::vocab::Kind;
use serde::Deserialize;
use std::fmt;

/// One piece of advice from the reviewing LLM.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Advice {
    /// New canonical tag, with other candidates as its aliases.
    Add {
        canonical: String,
        kind: Kind,
        #[serde(default)]
        aliases: Vec<String>,
    },
    /// Candidate `term` becomes an alias of the canonical `to`.
    Alias { term: String, to: String },
    /// `term` must never become a candidate again.
    Reject { term: String, reason: String },
    /// Undecided: `term` stays a candidate.
    Skip { term: String },
}

/// A command with the (1-based) reply line it came from, for messages.
#[derive(Debug, Clone, PartialEq)]
pub struct AdviceLine {
    pub line: usize,
    pub advice: Advice,
}

/// A reply line that is not a valid command.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub line: usize,
    pub text: String,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}: {}", self.line, self.message, self.text)
    }
}

/// Parse the whole reply. Returns every command, or every bad line: one
/// look at the errors shows all that is wrong with the reply.
pub fn parse_reply(text: &str) -> Result<Vec<AdviceLine>, Vec<ParseError>> {
    let mut commands = Vec::new();
    let mut errors = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("```") || line.starts_with('#') {
            continue;
        }
        let body = line.strip_prefix("- ").unwrap_or(line);
        match serde_yaml::from_str::<Advice>(body) {
            Ok(advice) => commands.push(AdviceLine {
                line: i + 1,
                advice,
            }),
            Err(e) => errors.push(ParseError {
                line: i + 1,
                text: line.to_string(),
                message: first_line(&e.to_string()),
            }),
        }
    }
    if errors.is_empty() {
        Ok(commands)
    } else {
        Err(errors)
    }
}

/// serde_yaml messages may span lines; keep error output one line each.
fn first_line(message: &str) -> String {
    message.lines().next().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dash_and_dashless_lines() {
        let got = parse_reply(
            "- {action: add, canonical: rauc, kind: tool, aliases: [rauc-daemon]}\n\
             {action: skip, term: x}",
        )
        .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].line, 1);
        assert_eq!(
            got[0].advice,
            Advice::Add {
                canonical: "rauc".into(),
                kind: Kind::Tool,
                aliases: vec!["rauc-daemon".into()],
            }
        );
        assert_eq!(got[1].line, 2);
        assert_eq!(got[1].advice, Advice::Skip { term: "x".into() });
    }

    #[test]
    fn skips_blank_fences_comments() {
        let got = parse_reply(
            "```yaml\n# advice\n\n- {action: reject, term: component, reason: generic}\n```\n",
        )
        .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].line, 4);
        assert_eq!(
            got[0].advice,
            Advice::Reject {
                term: "component".into(),
                reason: "generic".into(),
            }
        );
    }

    #[test]
    fn crlf_and_trailing_spaces() {
        let got = parse_reply("{action: skip, term: x}  \r\n{action: alias, term: a, to: b}\r\n")
            .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[1].advice,
            Advice::Alias {
                term: "a".into(),
                to: "b".into(),
            }
        );
    }

    #[test]
    fn collects_all_errors() {
        let errors =
            parse_reply("{action: add, canonical: x}\nnot yaml: [\n{action: frob, term: y}")
                .unwrap_err();
        let lines: Vec<usize> = errors.iter().map(|e| e.line).collect();
        assert_eq!(lines, [1, 2, 3]);
        assert!(
            errors[0].to_string().starts_with("line 1: "),
            "{}",
            errors[0]
        );
        assert!(
            errors[0]
                .to_string()
                .ends_with("{action: add, canonical: x}")
        );
    }

    #[test]
    fn unknown_field_is_error() {
        assert!(parse_reply("{action: skip, term: x, why: y}").is_err());
    }

    #[test]
    fn unknown_kind_is_error() {
        assert!(parse_reply("{action: add, canonical: x, kind: format}").is_err());
    }
}
