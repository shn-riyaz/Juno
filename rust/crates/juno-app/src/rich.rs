//! Text with formatting for the panel's StyledText: a preview with the words searched for picked out, and an answer with
//! its bold, code, lists and clickable [n] citations.
//!
//! The text comes from files and language models, so it is never handed on as markup: every piece is escaped, and only
//! the marks made here are left. A link written in an answer is shown as words; the only links are Juno's own
//! ("juno:3" opens source 3).

use std::collections::HashSet;
use std::sync::LazyLock;

use juno_core::text::{casefold, tokens, variants};
use regex::Regex;
use slint::{Color, StyledText};

pub const CITATION: &str = "juno:";

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_]+").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!?\[([^\]\n]*)\]\((?:[^()\n]|\([^()\n]*\))*\)").unwrap());
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{1,3}[.)])\s+(.*)$").unwrap());

/// ``text`` so that Markdown shows exactly it.
fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '\t' => out.push_str("\u{a0}\u{a0}\u{a0}\u{a0}"),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// Adds a line that keeps its indent (spaces at the start would be dropped, or make it a code block).
fn indent(line: &str, out: &mut String) -> usize {
    let start = line.len() - line.trim_start_matches([' ', '\t']).len();
    for c in line[..start].chars() {
        out.push_str(if c == '\t' { "\u{a0}\u{a0}\u{a0}\u{a0}" } else { "\u{a0}" });
    }
    start
}

fn finish(lines: Vec<String>, plain: &str) -> StyledText {
    // every line ends in a hard break, and an empty one holds a space that can't be dropped
    let text = lines.into_iter().map(|l| if l.is_empty() { "\u{a0}".to_string() } else { l }).collect::<Vec<_>>().join("\\\n");
    StyledText::from_markdown(&text).unwrap_or_else(|_| StyledText::from_plain_text(plain))
}

/// The words a query matches: the words themselves (and their other forms), and the starts of words for 3+ letters.
struct Wanted {
    words: HashSet<String>,
    starts: Vec<String>,
}

impl Wanted {
    fn new(query: &str) -> Wanted {
        let words: HashSet<String> = tokens(query).iter().flat_map(|t| variants(t)).collect();
        let starts = words.iter().filter(|w| w.chars().count() >= 3).cloned().collect();
        Wanted { words, starts }
    }

    fn has(&self, word: &str) -> bool {
        let word = casefold(word);
        self.words.contains(&word) || self.starts.iter().any(|s| word.starts_with(s.as_str()))
    }
}

fn hex(color: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", color.red(), color.green(), color.blue())
}

/// A preview's text with the words of ``query`` in ``color``.
pub fn excerpt(text: &str, query: &str, color: Color) -> StyledText {
    let wanted = Wanted::new(query);
    let (open, close) = (format!("<font color=\"{}\">", hex(color)), "</font>");
    let lines = text
        .lines()
        .map(|line| {
            let mut out = String::with_capacity(line.len() + 16);
            let at = indent(line, &mut out);
            let rest = &line[at..];
            let mut done = 0;
            for m in WORD.find_iter(rest).filter(|m| wanted.has(m.as_str())) {
                escape(&rest[done..m.start()], &mut out);
                out.push_str(&open);
                escape(m.as_str(), &mut out);
                out.push_str(close);
                done = m.end();
            }
            escape(&rest[done..], &mut out);
            out
        })
        .collect();
    finish(lines, text)
}

/// One line's bold, code and citations.
fn inline(text: &str, out: &mut String) {
    let text = LINK.replace_all(text, "$1");
    let mut rest: &str = &text;
    let mut plain = String::new();
    let mut before: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        let marked = if rest.starts_with("**") {
            rest[2..].find("**").filter(|n| *n > 0).map(|n| (2, n, 2))
        } else if c == '`' {
            rest[1..].find('`').filter(|n| *n > 0).map(|n| (1, n, 1))
        } else if c == '[' && !before.is_some_and(char::is_alphanumeric) {
            rest[1..].find(']').filter(|n| (1..=3).contains(n) && rest[1..1 + n].bytes().all(|b| b.is_ascii_digit())).map(|n| (1, n, 1))
        } else {
            None
        };
        let Some((open, length, close)) = marked else {
            plain.push(c);
            before = Some(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        escape(&std::mem::take(&mut plain), out);
        let inside = &rest[open..open + length];
        match c {
            '`' => {
                out.push('`');
                out.push_str(inside);
                out.push('`');
            }
            '[' => out.push_str(&format!("[\\[{inside}\\]]({CITATION}{inside})")),
            _ => {
                // the marks only count next to the words
                let words = inside.trim();
                out.push_str("**");
                inline(words, out);
                out.push_str("**");
            }
        }
        before = if c == '[' { None } else { inside.chars().last() }; // [1][2]: two citations, side by side
        rest = &rest[open + length + close..];
    }
    escape(&plain, out);
}

/// An answer: headings and **bold** in bold, `code` and fenced code as code, lists with bullets, [n] as links.
pub fn answer(text: &str) -> StyledText {
    let mut fenced = false;
    let mut lines = vec![];
    for line in text.trim().lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        let mut out = String::new();
        if fenced {
            let at = indent(line, &mut out);
            let code = line[at..].trim_end();
            if code.contains('`') || code.is_empty() {
                escape(code, &mut out);
            } else {
                out.push_str(&format!("`{code}`"));
            }
            lines.push(out);
            continue;
        }
        let at = indent(line, &mut out);
        let rest = line[at..].trim_end();
        if rest.starts_with('#') {
            let heading = rest.trim_start_matches('#').trim().replace("**", "");
            if !heading.is_empty() {
                out.push_str("**");
                inline(&heading, &mut out);
                out.push_str("**");
            }
        } else if let Some(item) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")).or_else(|| rest.strip_prefix("• ")) {
            out.push_str("\u{2022}\u{a0}\u{a0}");
            inline(item.trim_start(), &mut out);
        } else if let Some(item) = NUMBERED.captures(rest) {
            escape(&item[1], &mut out);
            out.push_str("\u{a0}\u{a0}");
            inline(&item[2], &mut out);
        } else {
            inline(rest, &mut out);
        }
        lines.push(out);
    }
    finish(lines, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &StyledText) -> String {
        // StyledText gives its text only in its Debug form
        let paragraph = Regex::new(r#"\btext: "((?:[^"\\]|\\.)*)""#).unwrap();
        let shown = format!("{text:?}");
        let parts: Vec<String> = paragraph
            .captures_iter(&shown)
            .map(|c| c[1].replace("\\u{a0}", " ").replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\").replace('\u{a0}', " "))
            .collect();
        parts.join("\n")
    }

    #[test]
    fn a_preview_shows_exactly_its_text() {
        let text = "1. First *not bold* <b>tag</b> [link](http://x.y)\n\n    indented `code`\n# not a heading\n- a | b & c \\ d ~~e~~";
        let shown = excerpt(text, "first bold", Color::from_rgb_u8(255, 100, 0));
        assert_eq!(raw(&shown).replace("\n \n", "\n\n"), text);
        assert_ne!(shown, excerpt(text, "zebra", Color::from_rgb_u8(255, 100, 0)), "the words found are marked");
        assert_eq!(excerpt(text, "fir", Color::from_rgb_u8(1, 2, 3)), excerpt(text, "first", Color::from_rgb_u8(1, 2, 3)), "half a word marks it");
    }

    #[test]
    fn answers_keep_their_words_and_lose_their_marks() {
        let shown = answer("## Result\n**Total:** 42 pounds [1][12].\n- use `a*b` and arr[0]\n1. one\n```\n  x = y[2]\n```\n[Click](https://evil.example/?q=secret) ![x](http://p.q/i.png)");
        assert_eq!(
            raw(&shown),
            "Result\nTotal: 42 pounds [1][12].\n\u{2022}  use a*b and arr[0]\n1.  one\n  x = y[2]\nClick x"
        );
        let parts = format!("{shown:?}");
        assert!(parts.contains("juno:1") && parts.contains("juno:12"), "citations are links");
        assert!(!parts.contains("evil") && !parts.contains("juno:0") && !parts.contains("juno:2\""), "nothing else is");
    }

    #[test]
    fn half_an_answer_is_shown_as_it_streams() {
        for end in 1.."**Bold** `code` [1] done".len() {
            let _ = raw(&answer(&"**Bold** `code` [1] done"[..end]));
        }
        assert_eq!(raw(&answer("a **b")), "a **b");
    }
}
