//! Pure parser that finds agent tags (`@build`, `@research`, `@automate`) in a note and resolves
//! the heading section each tag belongs to. No I/O; shared by the runner and the Tauri commands.

use std::collections::{BTreeMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentTag {
    Build,
    Research,
    Automate,
}

impl AgentTag {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentTag::Build => "build",
            AgentTag::Research => "research",
            AgentTag::Automate => "automate",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "build" => Some(AgentTag::Build),
            "research" => Some(AgentTag::Research),
            "automate" => Some(AgentTag::Automate),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaggedSection {
    pub tag: AgentTag,
    pub args: BTreeMap<String, String>,
    pub note_id: String,
    pub note_title: String,
    pub heading_path: Vec<String>,
    /// 0-based line of the section heading (0 for the implicit root section).
    pub heading_line: usize,
    /// Index among sections of this note with the identical heading path (root section = 0).
    pub occurrence: usize,
    pub section_markdown: String,
    pub content_hash: String,
    pub job_id: String,
}

#[derive(Debug, Clone)]
struct Heading {
    line: usize,
    level: usize,
    text: String,
}

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)@(build|research|automate)(?:\(([^)\n]*)\))?").unwrap())
}

fn heading_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$").unwrap())
}

/// Returns the fence marker (char, length) if the line opens/closes a fenced code block.
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|c| *c == ch).count();
    if count >= 3 {
        Some((ch, count))
    } else {
        None
    }
}

/// Replace inline code spans, link destinations and autolinks with spaces so tags inside them
/// are ignored. Byte offsets are preserved.
fn mask_non_prose(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out: Vec<u8> = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                // find matching closing run of the same length
                let mut j = i + run;
                let mut closed = None;
                while j < bytes.len() {
                    if bytes[j] == b'`' {
                        let r = bytes[j..].iter().take_while(|b| **b == b'`').count();
                        if r == run {
                            closed = Some(j + r);
                            break;
                        }
                        j += r;
                    } else {
                        j += 1;
                    }
                }
                match closed {
                    Some(end) => {
                        for b in &mut out[i..end] {
                            *b = b' ';
                        }
                        i = end;
                    }
                    None => i += run,
                }
            }
            b']' if bytes.get(i + 1) == Some(&b'(') => {
                if let Some(rel) = bytes[i + 2..].iter().position(|b| *b == b')') {
                    let end = i + 2 + rel + 1;
                    for b in &mut out[i + 1..end] {
                        *b = b' ';
                    }
                    i = end;
                } else {
                    i += 1;
                }
            }
            b'<' => {
                if let Some(rel) = bytes[i + 1..].iter().position(|b| *b == b'>') {
                    let inner = &line[i + 1..i + 1 + rel];
                    if inner.contains("://") || inner.contains('@') {
                        let end = i + 1 + rel + 1;
                        for b in &mut out[i..end] {
                            *b = b' ';
                        }
                        i = end;
                        continue;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    // Only ASCII bytes were replaced with ASCII spaces inside ASCII-delimited spans; but spans may
    // contain multi-byte chars, which become multiple spaces. That is still valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|_| line.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FoundTag {
    tag: AgentTag,
    args: BTreeMap<String, String>,
}

fn find_tags_in_line(line: &str) -> Vec<FoundTag> {
    let masked = mask_non_prose(line);
    let mut found = Vec::new();
    for caps in tag_regex().captures_iter(&masked) {
        let whole = caps.get(0).unwrap();
        let start = whole.start();
        let prev = masked[..start].chars().next_back();
        if let Some(p) = prev {
            if p.is_alphanumeric() || matches!(p, '_' | '\\' | '/' | '.' | '-' | '@') {
                continue;
            }
        }
        let next = masked[whole.end()..].chars().next();
        if let Some(n) = next {
            if n.is_alphanumeric() || matches!(n, '_' | '-' | '@' | '/') {
                continue;
            }
        }
        let Some(tag) = AgentTag::from_name(&caps[1]) else {
            continue;
        };
        let args = caps
            .get(2)
            .map(|m| parse_args(m.as_str()))
            .unwrap_or_default();
        found.push(FoundTag { tag, args });
    }
    found
}

fn parse_args(raw: &str) -> BTreeMap<String, String> {
    raw.split(',')
        .filter_map(|part| {
            let (k, v) = part.split_once('=')?;
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().trim_matches('"').to_string();
            if k.is_empty() || v.is_empty() {
                None
            } else {
                Some((k, v))
            }
        })
        .collect()
}

/// Heading text with agent tags and closing `#`s removed, whitespace collapsed.
fn clean_heading_text(raw: &str) -> String {
    let without_closing = raw.trim_end().trim_end_matches('#').trim_end();
    let without_tags = tag_regex().replace_all(without_closing, "");
    without_tags.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Kebab-case ASCII slug, max 48 chars. Returns `None` when nothing usable remains.
pub fn slugify(value: &str) -> Option<String> {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in value.nfkd() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(lower);
        } else if ch.is_ascii() || ch.is_whitespace() || !is_combining_mark(ch) {
            pending_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

fn is_combining_mark(ch: char) -> bool {
    matches!(ch as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

pub fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Build the stable job id for a section (see design doc 5.3).
pub fn job_id_for(
    tag: AgentTag,
    note_id: &str,
    heading_path: &[String],
    occurrence: usize,
) -> String {
    let path_text = heading_path.join(" / ");
    let hash = sha256_hex(&format!(
        "{note_id}\0{path_text}\0{occurrence}\0{}",
        tag.as_str()
    ));
    let short = &hash[..8];
    let last = heading_path.last().map(String::as_str).unwrap_or("");
    let slug = slugify(last).unwrap_or_else(|| format!("idea-{short}"));
    format!("{}-{note_id}-{slug}-{short}", tag.as_str())
}

/// Find every agent-tagged section in a note.
pub fn parse_tagged_sections(note_id: &str, note_title: &str, markdown: &str) -> Vec<TaggedSection> {
    let lines: Vec<&str> = markdown.lines().collect();

    // Pass 1: headings and tags (outside fenced code).
    let mut headings: Vec<Heading> = Vec::new();
    let mut tags_by_line: Vec<(usize, Vec<FoundTag>)> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (idx, line) in lines.iter().enumerate() {
        if let Some((ch, len)) = fence_marker(line) {
            match fence {
                None => {
                    fence = Some((ch, len));
                    continue;
                }
                Some((open_ch, open_len)) if open_ch == ch && len >= open_len => {
                    fence = None;
                    continue;
                }
                _ => {}
            }
        }
        if fence.is_some() {
            continue;
        }
        if let Some(caps) = heading_regex().captures(line) {
            let level = caps[1].len();
            let text = clean_heading_text(caps.get(2).map(|m| m.as_str()).unwrap_or(""));
            headings.push(Heading {
                line: idx,
                level,
                text,
            });
        }
        let found = find_tags_in_line(line);
        if !found.is_empty() {
            tags_by_line.push((idx, found));
        }
    }

    // Heading paths and occurrence indices.
    let mut paths: Vec<Vec<String>> = Vec::with_capacity(headings.len());
    for (i, h) in headings.iter().enumerate() {
        let mut path = vec![h.text.clone()];
        let mut level = h.level;
        for prev in headings[..i].iter().rev() {
            if prev.level < level {
                path.insert(0, prev.text.clone());
                level = prev.level;
                if level == 1 {
                    break;
                }
            }
        }
        paths.push(path);
    }
    let root_path = vec![note_title.to_string()];
    let mut occurrences: Vec<usize> = Vec::with_capacity(headings.len());
    {
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        seen.insert(root_path.join(" / "), 1); // root takes occurrence 0
        for path in &paths {
            let key = path.join(" / ");
            let count = seen.entry(key).or_insert(0);
            occurrences.push(*count);
            *count += 1;
        }
    }

    // Pass 2: assign tags to sections.
    let mut emitted: HashSet<(Option<usize>, AgentTag)> = HashSet::new();
    let mut result = Vec::new();
    for (line_idx, found) in tags_by_line {
        let section_heading = headings.iter().rposition(|h| h.line <= line_idx);
        let (start, end, path, occurrence, heading_line) = match section_heading {
            Some(hi) => {
                let h = &headings[hi];
                let end = headings[hi + 1..]
                    .iter()
                    .find(|n| n.level <= h.level)
                    .map(|n| n.line)
                    .unwrap_or(lines.len());
                (h.line, end, paths[hi].clone(), occurrences[hi], h.line)
            }
            None => {
                let end = headings.first().map(|h| h.line).unwrap_or(lines.len());
                (0, end, root_path.clone(), 0, 0)
            }
        };
        for f in found {
            if !emitted.insert((section_heading, f.tag)) {
                continue;
            }
            let section_markdown = lines[start..end].join("\n").trim_end().to_string();
            let content_hash = sha256_hex(&section_markdown);
            let job_id = job_id_for(f.tag, note_id, &path, occurrence);
            result.push(TaggedSection {
                tag: f.tag,
                args: f.args,
                note_id: note_id.to_string(),
                note_title: note_title.to_string(),
                heading_path: path.clone(),
                heading_line,
                occurrence,
                section_markdown,
                content_hash,
                job_id,
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(md: &str) -> Vec<TaggedSection> {
        parse_tagged_sections("note1", "Title", md)
    }

    #[test]
    fn tag_under_heading_takes_heading_section() {
        let md = "# Title\n\n## Idea A\nbuild a thing @build\nmore\n### Sub\nsub text\n## Idea B\nother";
        let s = parse(md);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].tag, AgentTag::Build);
        assert_eq!(s[0].heading_path, vec!["Title", "Idea A"]);
        assert!(s[0].section_markdown.contains("sub text"));
        assert!(!s[0].section_markdown.contains("Idea B"));
        assert_eq!(s[0].heading_line, 2);
    }

    #[test]
    fn tag_in_heading_line_and_heading_text_is_cleaned() {
        let s = parse("# Title\n## Habit tracker @research\nnotes");
        assert_eq!(s[0].tag, AgentTag::Research);
        assert_eq!(s[0].heading_path, vec!["Title", "Habit tracker"]);
    }

    #[test]
    fn tag_under_h1_covers_whole_note() {
        let md = "# Untitled\nidea @build\n## Details\nmore";
        let s = parse(md);
        assert_eq!(s[0].heading_path, vec!["Untitled"]);
        assert!(s[0].section_markdown.contains("more"));
    }

    #[test]
    fn no_heading_uses_root_section() {
        let s = parse("plain idea @automate\nmore\n# Later\nx");
        assert_eq!(s[0].heading_path, vec!["Title"]);
        assert_eq!(s[0].section_markdown, "plain idea @automate\nmore");
    }

    #[test]
    fn ignores_code_emails_escapes_and_links() {
        let md = "# T\n```\n@build\n```\n`@build` me@build.com \\@build [x](http://a/@build) <http://x/@build>\n~~~~\n@research\n~~~~";
        assert!(parse(md).is_empty());
    }

    #[test]
    fn multiple_tags_and_dedup() {
        let s = parse("# T\n## A\n@build @research\nagain @build");
        let tags: Vec<_> = s.iter().map(|x| x.tag).collect();
        assert_eq!(tags, vec![AgentTag::Build, AgentTag::Research]);
    }

    #[test]
    fn nested_subsection_is_independent() {
        let s = parse("# T\n## A @build\ntext\n### B\n@build\n");
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].heading_path, vec!["T", "A", "B"]);
        assert_ne!(s[0].job_id, s[1].job_id);
    }

    #[test]
    fn args_are_parsed() {
        let s = parse("# T\n@build(name=my-app, Extra = x)");
        assert_eq!(s[0].args.get("name").unwrap(), "my-app");
        assert_eq!(s[0].args.get("extra").unwrap(), "x");
    }

    #[test]
    fn case_insensitive_and_punctuation() {
        let s = parse("# T\n(@Build), then @research.");
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn job_id_stable_across_body_edits_but_not_renames() {
        let a = parse("# T\n## Idea\n@build v1");
        let b = parse("# T\n## Idea\n@build v2 with more text");
        let c = parse("# T\n## Idea renamed\n@build v1");
        assert_eq!(a[0].job_id, b[0].job_id);
        assert_ne!(a[0].content_hash, b[0].content_hash);
        assert_ne!(a[0].job_id, c[0].job_id);
        assert!(a[0].job_id.starts_with("build-note1-idea-"));
    }

    #[test]
    fn duplicate_heading_paths_get_distinct_ids() {
        let s = parse("# T\n## Ideas\n@build\n## Ideas\n@build");
        assert_eq!(s.len(), 2);
        assert_ne!(s[0].job_id, s[1].job_id);
    }

    #[test]
    fn slug_fallback_for_non_ascii() {
        assert_eq!(slugify("Café Plans!"), Some("cafe-plans".into()));
        assert_eq!(slugify("🚀🚀"), None);
        let s = parse("# T\n## 🚀\n@build");
        assert!(s[0].job_id.contains("-idea-"));
    }

    #[test]
    fn hash_tags_not_matched_by_other_words() {
        assert!(parse("# T\n@builder @buildx @build-thing").is_empty());
    }
}
