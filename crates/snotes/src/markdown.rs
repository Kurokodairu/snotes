//! One Markdown note per page, for an Obsidian vault: YAML front matter, then
//! per deck row the slide's text (folded away in a callout) and the
//! handwriting transcript, or on a free page the transcript blocks in order.
//!
//! Pure text in and out; reading the page and writing the vault is in
//! `obsidian.rs`. The note is derived like the transcript: the ink stays the
//! source of truth and the next export replaces the file.

use crate::transcript::{BlockKey, TranscriptBlock};
use std::fmt::Write as _;

/// `source:` in the front matter of every note SnoteS writes.
pub const SOURCE: &str = "snotes";
/// Front matter key holding the page's place in the library (see
/// [`NoteMeta::key`]); a later export finds its earlier file by it.
pub const KEY_FIELD: &str = "snotes_path";
/// Front matter key holding the page's folder name.
pub const ID_FIELD: &str = "snotes_page";
/// Said instead of a transcript when the page has none.
pub const NO_TRANSCRIPT: &str =
    "*No handwriting transcript yet. Turn on Transcribe handwriting in SnoteS to get one.*";
/// Longest file name stem, in characters (well under the 255-byte limit).
const STEM_MAX: usize = 100;

/// What the front matter says about a page.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteMeta {
    pub title: String,
    pub notebook: Option<String>,
    pub section: Option<String>,
    /// The page's folder name.
    pub page_id: String,
    /// Where the page is: `<notebook id>/<section id>/<page id>` inside the
    /// library, else the page folder's absolute path.
    pub key: String,
    /// `YYYY-MM-DD`.
    pub created: Option<String>,
    pub updated: Option<String>,
}

/// The page's content apart from the transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum NoteBody {
    /// Rows top to bottom: slide number and the slide's text (may be empty).
    Deck(Vec<(u32, String)>),
    Free,
}

/// The whole note. `transcript` is `None` when the page has no
/// `transcript.md`; blocks without text count as no transcript.
pub fn build_note(
    meta: &NoteMeta,
    body: &NoteBody,
    transcript: Option<&[TranscriptBlock]>,
) -> String {
    let blocks: Vec<&TranscriptBlock> = transcript
        .unwrap_or_default()
        .iter()
        .filter(|b| !b.text.trim().is_empty())
        .collect();
    let mut out = front_matter(meta);
    out.push_str("\n%% Exported from SnoteS. The next export replaces this file; the handwriting stays in SnoteS. %%\n");
    if blocks.is_empty() {
        let _ = write!(out, "\n{NO_TRANSCRIPT}\n");
    }
    match body {
        NoteBody::Deck(rows) => {
            for (slide, text) in rows {
                let slide_text = text.trim();
                let ink = blocks
                    .iter()
                    .find(|b| b.key == BlockKey::Row(*slide))
                    .map(|b| b.text.trim());
                if slide_text.is_empty() && ink.is_none() {
                    continue;
                }
                let _ = writeln!(out, "\n## Slide {slide}");
                if !slide_text.is_empty() {
                    out.push_str("\n> [!note]- Slide text\n");
                    for line in slide_text.lines() {
                        let line = escape_text(line.trim_end());
                        if line.is_empty() {
                            out.push_str(">\n");
                        } else {
                            let _ = writeln!(out, "> {line}");
                        }
                    }
                }
                if let Some(ink) = ink {
                    let _ = writeln!(out, "\n{ink}");
                }
            }
        }
        NoteBody::Free => {
            for b in blocks.iter().filter(|b| matches!(b.key, BlockKey::Free(_))) {
                let _ = writeln!(out, "\n{}", b.text.trim());
            }
        }
    }
    out
}

/// The `---` block at the top. Every text value is double-quoted.
fn front_matter(meta: &NoteMeta) -> String {
    let mut out = String::from("---\n");
    let mut field = |k: &str, v: &str| {
        let _ = writeln!(out, "{k}: {}", yaml_quote(v));
    };
    field("title", &meta.title);
    if let Some(n) = &meta.notebook {
        field("notebook", n);
    }
    if let Some(s) = &meta.section {
        field("section", s);
    }
    field("source", SOURCE);
    field(ID_FIELD, &meta.page_id);
    field(KEY_FIELD, &meta.key);
    // Dates unquoted, so Obsidian shows them as dates.
    for (k, v) in [("created", &meta.created), ("updated", &meta.updated)] {
        if let Some(d) = v.as_deref().filter(|d| is_date(d)) {
            let _ = writeln!(out, "{k}: {d}");
        }
    }
    out.push_str("---\n");
    out
}

/// `YYYY-MM-DD` (digits and dashes in the right places).
pub fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// A YAML double-quoted scalar: backslash, quote and control characters
/// escaped, so any title is safe.
pub fn yaml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Undo [`yaml_quote`]; an unquoted value is taken as it stands.
fn yaml_unquote(v: &str) -> Option<String> {
    let v = v.trim();
    let Some(inner) = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return Some(v.to_string());
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// The value of `key` in the front matter at the top of `text`, if any.
pub fn front_matter_value(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    for line in lines {
        if line.trim_end() == "---" {
            return None;
        }
        if let Some(v) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
            return yaml_unquote(v);
        }
    }
    None
}

/// Backslash-escape the characters that would turn plain slide text into
/// Markdown, links, tags, tables or maths in Obsidian.
fn escape_text(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '$' | '~' | '='
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A file or folder name that works in Obsidian and on every file system:
/// no path separators, no characters Obsidian refuses in names or links
/// (`* " \ / < > : | ? # ^ [ ]`), no control characters, no leading dot (a
/// hidden file), no trailing dot or space, at most 100 characters. An empty
/// result becomes "Untitled".
pub fn safe_name(name: &str) -> String {
    let mapped: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            '*' | '"' | '<' | '>' | '|' | '?' | '#' | '^' | '[' | ']' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let collapsed = mapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = collapsed.chars().take(STEM_MAX).collect();
    let trimmed = short
        .trim_start_matches(['.', ' ', '-'])
        .trim_end_matches(['.', ' '])
        .to_string();
    if trimmed.is_empty() {
        "Untitled".into()
    } else {
        trimmed
    }
}

/// `YYYY-MM-DD` (UTC) of a time given as seconds since 1970.
pub fn utc_date(secs: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> NoteMeta {
        NoteMeta {
            title: "Lecture 3: \"AC\" circuits".into(),
            notebook: Some("FYS230".into()),
            section: Some("Lectures".into()),
            page_id: "2026-10-12-lecture-3".into(),
            key: "fys230/lectures/2026-10-12-lecture-3".into(),
            created: Some("2026-10-12".into()),
            updated: Some("2026-12-11".into()),
        }
    }

    fn block(key: BlockKey, text: &str) -> TranscriptBlock {
        TranscriptBlock {
            key,
            hash: "00".into(),
            bbox: (0.0, 0.0, 1.0, 1.0),
            text: text.into(),
        }
    }

    #[test]
    fn a_deck_note_has_front_matter_slides_and_the_transcript() {
        let body = NoteBody::Deck(vec![
            (1, "Fasorer og impedans\nZ = R + jX".into()),
            (2, String::new()),
            (3, String::new()),
            (4, "Only slide text".into()),
        ]);
        let transcript = [
            block(BlockKey::Row(1), "Impedans: $Z = R + jX$"),
            block(BlockKey::Row(3), "$$\\int_0^1 x\\,dx$$"),
        ];
        let note = build_note(&meta(), &body, Some(&transcript));
        let expected = "---\n\
title: \"Lecture 3: \\\"AC\\\" circuits\"\n\
notebook: \"FYS230\"\n\
section: \"Lectures\"\n\
source: \"snotes\"\n\
snotes_page: \"2026-10-12-lecture-3\"\n\
snotes_path: \"fys230/lectures/2026-10-12-lecture-3\"\n\
created: 2026-10-12\n\
updated: 2026-12-11\n\
---\n\
\n%% Exported from SnoteS. The next export replaces this file; the handwriting stays in SnoteS. %%\n\
\n## Slide 1\n\
\n> [!note]- Slide text\n\
> Fasorer og impedans\n\
> Z \\= R + jX\n\
\nImpedans: $Z = R + jX$\n\
\n## Slide 3\n\
\n$$\\int_0^1 x\\,dx$$\n\
\n## Slide 4\n\
\n> [!note]- Slide text\n\
> Only slide text\n";
        assert_eq!(note, expected);
        assert!(!note.contains(NO_TRANSCRIPT));
        assert!(!note.contains("Slide 2"), "a row with nothing is skipped");
    }

    #[test]
    fn a_free_note_lists_the_blocks_in_order() {
        let transcript = [
            block(BlockKey::Free(1), "Oppgave 1\n\na) $x^2$"),
            block(BlockKey::Free(2), "   "),
            block(BlockKey::Free(3), "b) ferdig"),
        ];
        let note = build_note(
            &NoteMeta {
                notebook: None,
                section: None,
                created: None,
                updated: None,
                ..meta()
            },
            &NoteBody::Free,
            Some(&transcript),
        );
        assert!(!note.contains("notebook:"));
        assert!(!note.contains("created:"));
        let body = note.split("%%\n").nth(1).unwrap();
        assert_eq!(body, "\nOppgave 1\n\na) $x^2$\n\nb) ferdig\n");
    }

    #[test]
    fn a_page_without_a_transcript_says_so_in_one_line() {
        for transcript in [None, Some(&[][..])] {
            let note = build_note(&meta(), &NoteBody::Free, transcript);
            assert_eq!(note.matches(NO_TRANSCRIPT).count(), 1);
            assert!(note.ends_with(&format!("{NO_TRANSCRIPT}\n")));
        }
        // A deck page still gets its slide text.
        let body = NoteBody::Deck(vec![(1, "Intro".into()), (2, String::new())]);
        let note = build_note(&meta(), &body, None);
        assert!(note.contains(NO_TRANSCRIPT));
        assert!(note.contains("## Slide 1\n\n> [!note]- Slide text\n> Intro\n"));
        assert!(!note.contains("Slide 2"));
    }

    #[test]
    fn slide_text_cannot_become_markdown() {
        let body = NoteBody::Deck(vec![(1, "# Not a heading\n[[link]] | $5 *x*".into())]);
        let note = build_note(&meta(), &body, None);
        assert!(note.contains("> \\# Not a heading\n> \\[\\[link\\]\\] \\| \\$5 \\*x\\*\n"));
    }

    #[test]
    fn front_matter_values_round_trip_through_quoting() {
        for s in [
            "plain",
            "a \"b\" \\ c",
            "line\nbreak\ttab",
            "bell\u{7}",
            "æøå: #1",
        ] {
            assert_eq!(yaml_unquote(&yaml_quote(s)).as_deref(), Some(s));
        }
        let note = build_note(&meta(), &NoteBody::Free, None);
        assert_eq!(
            front_matter_value(&note, KEY_FIELD).as_deref(),
            Some("fys230/lectures/2026-10-12-lecture-3")
        );
        assert_eq!(
            front_matter_value(&note, "title").as_deref(),
            Some("Lecture 3: \"AC\" circuits")
        );
        assert_eq!(front_matter_value("# no front matter", KEY_FIELD), None);
        assert_eq!(
            front_matter_value("---\ntitle: x\n---\nsnotes_path: y", KEY_FIELD),
            None
        );
    }

    #[test]
    fn names_are_safe_for_obsidian_and_the_file_system() {
        assert_eq!(safe_name("Lecture 3: AC/DC"), "Lecture 3- AC-DC");
        assert_eq!(
            safe_name("What? #1 [draft] a|b ^x *y* \"q\""),
            "What 1 draft a b x y q"
        );
        assert_eq!(safe_name("..hidden"), "hidden");
        assert_eq!(safe_name("../../etc"), "etc");
        assert_eq!(safe_name("ends with dots..."), "ends with dots");
        assert_eq!(safe_name("tab\tand\nnewline"), "tab and newline");
        assert_eq!(safe_name("Øving 4 – æøå"), "Øving 4 – æøå");
        assert_eq!(safe_name(""), "Untitled");
        assert_eq!(safe_name(" ?*# "), "Untitled");
        assert_eq!(safe_name(&"é".repeat(300)).chars().count(), STEM_MAX);
        for name in ["a/b", "x\\y", "..", "."] {
            let safe = safe_name(name);
            assert!(!safe.contains('/') && !safe.contains('\\') && !safe.starts_with('.'));
        }
    }

    #[test]
    fn dates_come_out_as_utc_days() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_796_947_200 + 86_399), "2026-12-11");
        assert!(is_date("2026-10-12"));
        assert!(!is_date("2026-1-12"));
        assert!(!is_date("yesterday!"));
    }
}
