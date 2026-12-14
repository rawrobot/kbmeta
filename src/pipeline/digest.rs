//! Shrink long documents before they go to the LLM (`run --max-chars`).
//!
//! Generating metadata (title, description, topics, tags...) needs the gist
//! of a document, not every word of it. On a slow, CPU-only machine the cost
//! of a request is dominated by prompt processing, which grows with the
//! document: a 60k-char article (~15k tokens) takes many minutes, while the
//! same article cut down to ~8k chars answers in well under a minute.
//!
//! [`Digest`] keeps two things from a long document:
//!
//! 1. **The head**: the first ~60 % of the budget, cut at a line boundary.
//!    The frontmatter, title, and intro usually say what the text is about.
//! 2. **An outline of the rest**: every Markdown heading after the head,
//!    which shows the topic structure of the whole document for very few
//!    characters. Lines inside code fences are ignored, so a Rust
//!    `#[derive(...)]` or a shell `# comment` is never taken for a heading.
//!
//! A one-line marker between the two tells the model the text was shortened.
//!
//! Only the LLM sees the digest. The staged note always gets the **full**
//! document body, and the vocab filter (`VocabFile::compact_prompt`) and the
//! duplicate check (`source_hash`) also run on the full text.

use std::borrow::Cow;

/// Share of the budget given to the head; the rest is for the outline.
const HEAD_SHARE_PERCENT: usize = 60;

/// How to shrink documents for the LLM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digest {
    /// Documents up to this many characters are sent unchanged. `0` = no
    /// limit, send every document whole.
    max_chars: usize,
}

impl Digest {
    pub fn new(max_chars: usize) -> Self {
        Self { max_chars }
    }

    /// A digest that never shortens anything.
    pub fn unlimited() -> Self {
        Self::new(0)
    }

    /// The text to send to the LLM for `md`.
    ///
    /// Returns `Cow::Borrowed(md)` when the document fits (or there is no
    /// limit), so the caller can tell "unchanged" from "shortened" with
    /// `matches!(.., Cow::Owned(_))`, and short documents cost no copy.
    ///
    /// Sizes are counted in characters, not bytes, so the limit means the
    /// same for English and for, say, Cyrillic text. The result stays within
    /// `max_chars`, except for the marker line and a possible fence closer
    /// (about 150 characters together).
    pub fn apply<'a>(&self, md: &'a str) -> Cow<'a, str> {
        let total = md.chars().count();
        if self.max_chars == 0 || total <= self.max_chars {
            return Cow::Borrowed(md);
        }

        let head_budget = self.max_chars * HEAD_SHARE_PERCENT / 100;
        let mut out = String::with_capacity(self.max_chars + 200);
        let mut used = 0;
        let mut fence = FenceTracker::default();
        let mut lines = md.split_inclusive('\n');
        // The first line that does not fit in the head, if any.
        let mut overflow = None;

        // 1. Head: whole lines while they fit in the budget.
        for line in lines.by_ref() {
            let len = line.chars().count();
            if used + len > head_budget {
                if used == 0 {
                    // The very first line alone is over budget (a huge
                    // single-line document): cut it at a char boundary
                    // rather than send nothing.
                    out.extend(line.chars().take(head_budget));
                    used = head_budget;
                } else {
                    overflow = Some(line);
                }
                break;
            }
            fence.track(line);
            out.push_str(line);
            used += len;
        }
        if !out.ends_with('\n') {
            out.push('\n');
        }
        // Cut in the middle of a code block: close it, or the model would
        // read the marker and the outline below as code. Decided before the
        // overflow line is tracked, since that line may be the real closer.
        if let Some(closer) = fence.open_marker() {
            out.push_str(closer);
            out.push('\n');
        }

        // 2. Outline: headings of everything after the head (the overflow
        // line included: it may itself be a heading), while they fit.
        let mut outline = Vec::new();
        for line in overflow.into_iter().chain(lines) {
            fence.push_heading_or_track(line, &mut outline);
        }
        let outline_budget = self.max_chars.saturating_sub(used);
        let mut outline_text = String::new();
        let mut outline_used = 0;
        let mut listed = 0;
        for heading in &outline {
            let len = heading.chars().count() + 1;
            if outline_used + len > outline_budget {
                break;
            }
            outline_text.push_str(heading);
            outline_text.push('\n');
            outline_used += len;
            listed += 1;
        }

        // 3. Marker, then the outline.
        out.push_str(&format!(
            "\n[document shortened for metadata: showing the first {used} of {total} characters"
        ));
        match (outline.len(), listed) {
            (0, _) => out.push_str("; no headings follow]\n"),
            (n, l) if l == n => out.push_str(", then the headings of the rest]\n\n"),
            (n, l) => out.push_str(&format!(
                ", then the first {l} of {n} headings of the rest]\n\n"
            )),
        }
        out.push_str(&outline_text);
        Cow::Owned(out)
    }
}

/// Follows Markdown code fences line by line.
///
/// A fence opens with a line of 3+ backticks or tildes (after optional
/// indentation, as CommonMark allows up to 3 spaces; we accept any) and
/// closes with a line of the same character, at least as long, and nothing
/// else on it. That rule matters for documents that show Markdown inside a
/// ```` ```` ```` fence: the inner ```` ``` ```` does not close it.
#[derive(Debug, Default)]
struct FenceTracker {
    /// The opening marker (e.g. "```" or "~~~~") while inside a fence.
    open: Option<String>,
}

impl FenceTracker {
    /// Update the state for one line.
    fn track(&mut self, line: &str) {
        let trimmed = line.trim();
        let marker: String = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .collect();
        let is_fence = marker.chars().count() >= 3
            && marker.chars().all(|c| c == marker.chars().next().unwrap());
        if !is_fence {
            return;
        }
        match &self.open {
            None => self.open = Some(marker),
            Some(open) => {
                let same_char = open.chars().next() == marker.chars().next();
                // A closer has nothing after the marker (no info string).
                if same_char && marker.len() >= open.len() && trimmed == marker {
                    self.open = None;
                }
            }
        }
    }

    /// The marker that would close the current fence, if one is open.
    fn open_marker(&self) -> Option<&str> {
        self.open.as_deref()
    }

    /// Add `line` to `outline` if it is a heading outside any fence, then
    /// update the fence state.
    fn push_heading_or_track<'a>(&mut self, line: &'a str, outline: &mut Vec<&'a str>) {
        if self.open.is_none() && is_heading(line) {
            outline.push(line.trim_end());
        } else {
            self.track(line);
        }
    }
}

/// An ATX heading: 1 to 6 `#`, then a space (or nothing: an empty heading
/// is legal but useless, so we skip it). `#[derive]`, `#!/bin/sh` and
/// `#hashtag` are not headings.
fn is_heading(line: &str) -> bool {
    let line = line.trim_end();
    let hashes = line.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&hashes)
        && line[hashes..].starts_with(' ')
        && !line[hashes..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_document_is_sent_unchanged() {
        let md = "# Title\n\nShort body.\n";
        assert!(matches!(Digest::new(100).apply(md), Cow::Borrowed(s) if s == md));
    }

    #[test]
    fn zero_means_no_limit() {
        let md = "x".repeat(100_000);
        assert!(matches!(Digest::unlimited().apply(&md), Cow::Borrowed(_)));
    }

    #[test]
    fn long_document_keeps_head_at_line_boundary_and_outline() {
        let mut md = String::from("# Title\n\nIntro line one.\nIntro line two.\n");
        for i in 1..=20 {
            md.push_str(&format!(
                "\n## Section {i}\n\n{}\n",
                "body text ".repeat(20)
            ));
        }

        let out = Digest::new(400).apply(&md);
        let out = out.as_ref();

        assert!(out.starts_with("# Title\n\nIntro line one.\nIntro line two.\n"));
        // The head is whole lines: it never ends inside "body text".
        let head = out.split("\n[document shortened").next().unwrap();
        assert!(md.starts_with(head), "head must be a prefix of the doc");
        assert!(head.ends_with('\n'));
        // The outline lists the later sections and states the totals.
        assert!(out.contains("## Section 20\n"), "{out}");
        assert!(out.contains(&format!("of {} characters", md.chars().count())));
        assert!(!out.contains(&"body text ".repeat(20)[..100].repeat(3)));
    }

    #[test]
    fn result_respects_budget_roughly() {
        let md = format!("# T\n{}", "## Heading line here\nbody\n".repeat(2000));
        let out = Digest::new(1000).apply(&md);
        // Budget plus marker line.
        assert!(out.chars().count() <= 1000 + 150, "{}", out.chars().count());
        assert!(out.contains("headings of the rest]"), "{out}");
        assert!(out.contains("then the first "), "outline was capped: {out}");
    }

    #[test]
    fn hash_lines_in_code_fences_are_not_headings() {
        let md = format!(
            "# Title\n{}\n```rust\n#[derive(Clone)]\n# not a heading\n```\n## Real heading\n~~~sh\n# shell comment\n~~~\n",
            "filler line\n".repeat(50)
        );
        let out = Digest::new(200).apply(&md);
        assert!(out.contains("## Real heading"), "{out}");
        assert!(!out.contains("#[derive"), "{out}");
        assert!(!out.contains("not a heading"), "{out}");
        assert!(!out.contains("shell comment"), "{out}");
    }

    #[test]
    fn head_cut_inside_code_block_closes_the_fence() {
        let md = format!(
            "# Title\n````md\n```\ninner\n```\n{}````\n## After\n",
            "code line\n".repeat(100)
        );
        let out = Digest::new(100).apply(&md);
        let head = out.split("\n[document shortened").next().unwrap();
        // The inner ``` lines did not close the 4-backtick fence, so the
        // digest closes it with the original marker.
        assert!(head.ends_with("````\n"), "{out}");
        assert!(out.contains("## After"), "{out}");
    }

    #[test]
    fn huge_single_line_is_cut_at_char_boundary() {
        let md = "é".repeat(5000); // 2 bytes per char: byte slicing would panic
        let out = Digest::new(100).apply(&md);
        assert!(out.starts_with(&"é".repeat(60)));
        assert!(out.contains("no headings follow"));
    }

    #[test]
    fn heading_detection() {
        assert!(is_heading("# Title\n"));
        assert!(is_heading("###### Deep"));
        assert!(!is_heading("####### Seven"));
        assert!(!is_heading("#[derive(Clone)]"));
        assert!(!is_heading("#hashtag"));
        assert!(!is_heading("#   "));
        assert!(!is_heading("text # not heading"));
    }
}
