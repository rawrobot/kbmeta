//! Whole-word, case-insensitive "does this document mention X?" checks.
//!
//! Used for two things:
//!
//! * choosing which technologies/tags the prompt offers
//!   (`VocabFile::compact_prompt`), and
//! * the guard against invented values: a language or technology the model
//!   returns is kept only if the document mentions it
//!   (`VocabIndex::classify`).
//!
//! Plain substring search was not good enough: the alias `git` matched inside
//! a `https://github.com/...` link and offered the `version-control` tag for
//! an article that never talks about version control, and `sh` (alias of
//! bash) matches "shared", "show", "crash"... in almost any text.
//!
//! Rules:
//!
//! * **Whole words.** An occurrence counts only if the characters right
//!   before and after it are not word characters (or are the start or end of
//!   the text). Word characters are alphanumerics plus `+` and `#`, so `C++`
//!   and `C#` are words and `c` does not match inside them. `-`, `.`, `/`
//!   and all other punctuation are boundaries, so `tokio` matches in
//!   `tokio-rs` and `otp` in `Erlang/OTP`. Multi-word terms (`erlang/otp`,
//!   `actor model`) work the same way: the whole phrase must be bounded.
//! * **URLs are ignored.** Everything from `http://` or `https://` up to
//!   the next whitespace, `)`, `]` or `>` is removed before matching. So are
//!   scheme-less links: a whitespace-delimited token that starts with `www.`
//!   or looks like `host.tld/path` (a dot before the first `/`). A link says
//!   where something is hosted, not what the document is about: in
//!   `github.com/tokio-rs/tokio`, `rs` is not the Rust alias.
//! * **Case-insensitive**, Unicode-aware (`str::to_lowercase`). Both the text
//!   and the term are lowered, and all slicing happens in the lowered text,
//!   so byte offsets always agree.
//!
//! A code fence's info string counts as a mention (```` ```erlang ```` mentions
//! erlang): backticks are not word characters. That is what we want, since a
//! code block in a language is strong evidence the document uses it.

use std::collections::HashSet;

/// A document prepared for repeated whole-word lookups: lowercased once,
/// URLs removed once. Build one per document and query it many times.
#[derive(Debug, Clone)]
pub struct MentionText {
    /// The document with links removed, original case: for [`MentionText::spelling`].
    clean: String,
    /// `clean`, lowercased: for whole-word lookups.
    lower: String,
    /// Lowercased languages named in code fence info strings
    /// (```` ```rust ```` -> `rust`). See [`MentionText::has_code_block`].
    code_languages: HashSet<String>,
}

impl MentionText {
    pub fn new(document: &str) -> Self {
        let clean = strip_bare_domains(&strip_urls(document));
        Self {
            code_languages: fence_languages(&document.to_lowercase()),
            lower: clean.to_lowercase(),
            clean,
        }
    }

    /// How the document itself spells `term`: the most frequent
    /// whole-word occurrence, compared ignoring ASCII case (ties: the first
    /// one seen). `None` if the term does not occur. Links are ignored, so
    /// `github.com/tokio-rs/tokio` does not vote for `tokio`.
    ///
    /// Used for technology candidates: the model often lowercases names
    /// (`tokio`, `grpc`), while the document uses the official casing
    /// (`Tokio`, `gRPC`), which is what the review should see. Only ASCII
    /// case differences are matched; a non-ASCII term found only in another
    /// case gives `None`, and the caller keeps the model's spelling.
    pub fn spelling(&self, term: &str) -> Option<String> {
        let term = term.trim();
        if term.is_empty() {
            return None;
        }
        let text = &self.clean;
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for (start, _) in text.char_indices() {
            let end = start + term.len();
            if end > text.len() || !text.is_char_boundary(end) {
                continue;
            }
            let found = &text[start..end];
            if !found.eq_ignore_ascii_case(term) {
                continue;
            }
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next();
            if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                continue;
            }
            match counts.iter_mut().find(|(s, _)| *s == found) {
                Some((_, n)) => *n += 1,
                None => counts.push((found, 1)),
            }
        }
        // `max_by_key` returns the last maximum; reverse so ties go to the
        // first spelling seen.
        counts
            .iter()
            .rev()
            .max_by_key(|(_, n)| *n)
            .map(|(s, _)| s.to_string())
    }

    /// True if the document has a fenced code block whose info string names
    /// `language` (case-insensitive): ```` ```rust ````, ```` ```rust,ignore ````,
    /// ```` ~~~ {.haskell} ````.
    ///
    /// Stronger evidence than a mention: an article can talk about Tokio or
    /// gRPC without either being a language, but a code block marked
    /// `erlang` means Erlang code is shown. Used to accept *unknown*
    /// languages (see `Guard::CodeLanguage`).
    pub fn has_code_block(&self, language: &str) -> bool {
        self.code_languages
            .contains(language.trim().to_lowercase().as_str())
    }

    /// True if `term` (trimmed, case-insensitive) occurs as a whole word or
    /// phrase. An empty term is never mentioned.
    pub fn contains_word(&self, term: &str) -> bool {
        let term = term.trim().to_lowercase();
        if term.is_empty() {
            return false;
        }
        self.lower.match_indices(&term).any(|(start, found)| {
            let before = self.lower[..start].chars().next_back();
            let after = self.lower[start + found.len()..].chars().next();
            !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
        })
    }
}

/// Replace scheme-less links with one space each (see the module docs).
///
/// Works token by token (whitespace-delimited), after `strip_urls`. A token
/// is a link if, ignoring leading `(`, `[`, `<`, it starts with `www.` or its
/// part before the first `/` contains a dot and only host characters
/// (alphanumerics, `.`, `-`). That keeps `erlang/otp` (no dot) and
/// `serde.json` (no slash) as words.
fn strip_bare_domains(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for piece in text.split_inclusive(char::is_whitespace) {
        let token = piece.trim_end().trim_start_matches(['(', '[', '<']);
        if looks_like_bare_link(token) {
            // Keep the whitespace that ended the piece, so lines stay lines.
            out.push(' ');
            out.push_str(&piece[piece.trim_end().len()..]);
        } else {
            out.push_str(piece);
        }
    }
    out
}

fn looks_like_bare_link(token: &str) -> bool {
    if token.starts_with("www.") {
        return true;
    }
    let Some((host, _path)) = token.split_once('/') else {
        return false;
    };
    host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || c == '.' || c == '-')
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '+' || c == '#'
}

/// Collect the languages of all fenced code blocks.
///
/// Fences follow CommonMark closely enough for this purpose: an opening
/// line starts (after indentation) with 3+ backticks or tildes, and the
/// first word of the rest is the language (`{`, `.` and anything after `,`
/// or whitespace are dropped). The block ends at a line of the same
/// character, at least as long, with nothing else on it. Lines inside a block
/// are never read as fences, so an inner ```` ```md ```` example in a
/// ```` ```` ```` block is not collected, and neither is inline
/// ```` ```code``` ```` in the middle of a line.
fn fence_languages(lower: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut open: Option<(char, usize)> = None;
    for line in lower.lines() {
        let trimmed = line.trim();
        let Some(ch) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') else {
            continue;
        };
        let run = trimmed.chars().take_while(|c| *c == ch).count();
        if run < 3 {
            continue;
        }
        let rest = &trimmed[run..];
        match open {
            None => {
                let info = rest.trim().trim_start_matches(['{', '.']);
                let lang: String = info
                    .chars()
                    .take_while(|c| !c.is_whitespace() && !matches!(c, ',' | '}' | '`'))
                    .collect();
                if !lang.is_empty() {
                    found.insert(lang);
                }
                open = Some((ch, run));
            }
            Some((open_ch, open_run)) => {
                if ch == open_ch && run >= open_run && rest.trim().is_empty() {
                    open = None;
                }
            }
        }
    }
    found
}

/// Replace every `http://` / `https://` URL with one space. The space keeps
/// the words on either side apart (`see<url>git` must not become `seegit`).
fn strip_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // Search an ASCII-lowercased copy: same byte offsets as `rest`, and the
    // text may be in its original case (`HTTPS://`).
    while let Some(pos) = {
        let lower = rest.to_ascii_lowercase();
        lower
            .find("http://")
            .into_iter()
            .chain(lower.find("https://"))
            .min()
    } {
        out.push_str(&rest[..pos]);
        out.push(' ');
        let url = &rest[pos..];
        let end = url
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>'))
            .unwrap_or(url.len());
        rest = &url[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_only() {
        let t = MentionText::new("We use Git daily. Shared state and crash.");
        assert!(t.contains_word("git"));
        assert!(t.contains_word("GIT"));
        assert!(!t.contains_word("sh")); // not inside "shared"/"crash"
    }

    #[test]
    fn urls_are_ignored() {
        let t =
            MentionText::new("see https://github.com/x/git-tool) and [link](http://sqlite.org)");
        assert!(!t.contains_word("github"));
        assert!(!t.contains_word("git"));
        assert!(!t.contains_word("sqlite"));
    }

    #[test]
    fn bare_domain_links_are_ignored_too() {
        // Review finding: `rs` (alias of rust) matched inside `tokio-rs` of
        // a scheme-less link, and `github` was taken as a mention.
        let t = MentionText::new("Source: github.com/tokio-rs/tokio, see www.erlang.org too.");
        assert!(!t.contains_word("rs"));
        assert!(!t.contains_word("github"));
        assert!(!t.contains_word("erlang"));
        assert!(t.contains_word("source"));
        assert!(t.contains_word("see"));
        // Ordinary dotted words and paths are not links.
        let t = MentionText::new("Use serde.json and Erlang/OTP; e.g. this.");
        assert!(t.contains_word("serde"));
        assert!(t.contains_word("erlang"));
    }

    #[test]
    fn code_block_languages_come_from_fence_info_strings() {
        let t = MentionText::new(
            "Intro mentions Tokio.\n```Rust,ignore\nfn x() {}\n```\n  ~~~ {.haskell}\nx\n~~~\n```c++\n```\ninline ```fake``` here\n```\nplain\n```\n",
        );
        assert!(t.has_code_block("rust"));
        assert!(t.has_code_block("RUST"));
        assert!(t.has_code_block("haskell"));
        assert!(t.has_code_block("c++"));
        assert!(!t.has_code_block("tokio")); // prose only
        assert!(!t.has_code_block("fake")); // inline, not a fence line
        assert!(!t.has_code_block("plain")); // inside a block, not an info string
        assert!(!t.has_code_block(""));
    }

    #[test]
    fn spelling_is_the_most_frequent_document_form() {
        let t = MentionText::new(
            "See https://github.com/tokio-rs/tokio and github.com/tokio-rs/x. \
             We use Tokio. tokio is fast. Tokio again. TokioX is different.",
        );
        assert_eq!(t.spelling("tokio").as_deref(), Some("Tokio"));
        assert_eq!(t.spelling("TOKIO").as_deref(), Some("Tokio"));
        assert_eq!(t.spelling("kafka"), None);
        assert_eq!(t.spelling(" "), None);
    }

    #[test]
    fn fence_info_string_counts_as_mention() {
        assert!(MentionText::new("```erlang\nx\n```").contains_word("erlang"));
    }

    #[test]
    fn plus_and_hash_are_word_chars_dash_slash_dot_are_not() {
        let t = MentionText::new("C++ and C# with tokio-rs, Erlang/OTP, serde.json");
        assert!(t.contains_word("c++"));
        assert!(t.contains_word("c#"));
        assert!(!t.contains_word("c"));
        assert!(t.contains_word("tokio"));
        assert!(t.contains_word("otp"));
        assert!(t.contains_word("erlang/otp")); // multi-token phrase
        assert!(t.contains_word("serde"));
    }

    #[test]
    fn unicode_and_empty() {
        let t = MentionText::new("Über Zürich");
        assert!(t.contains_word("zürich"));
        assert!(!t.contains_word("  "));
    }
}
