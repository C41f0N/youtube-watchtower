use regex::Regex;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, Default)]
pub struct IndexedText {
    pub text: String,
    pub hashtags: Vec<String>,
    pub chapter_titles: Vec<String>,
}

const MAX_TITLE_CHARS: usize = 160;
const MAX_TAG_CHARS: usize = 80;
const MAX_CHAPTERS: usize = 24;
const MAX_TEXT_CHARS: usize = 512;

fn hashtag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"#([\w\u{00c0}-\u{024f}\u{0370}-\u{03ff}\u{0400}-\u{04ff}\u{0590}-\u{05ff}\u{0600}-\u{06ff}\u{0900}-\u{097f}\u{3040}-\u{30ff}\u{4e00}-\u{9fff}\u{ac00}-\u{d7af}]{1,64})").unwrap()
    })
}

fn chapter_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*[-–—•*(\[]?\s*(?P<h>\d{1,2}):(?P<m>[0-5]\d)(?::(?P<s>[0-5]\d))?\s*[)\]–—-]?\s*(?P<label>\S.*)$").unwrap()
    })
}

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)https?://\S+").unwrap())
}

fn bare_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:www\.)?[\w-]+\.(?:com|net|org|io|co|ly|me|gg|tv|link)\S*$").unwrap()
    })
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn normalize_ws(text: &str) -> String {
    let normalized: String = text.nfkc().collect();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn extract_hashtags(texts: &[Option<&str>], limit: usize) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut keys = std::collections::HashSet::new();
    for text in texts {
        let Some(text) = text else { continue };
        for caps in hashtag_re().captures_iter(text) {
            let tag = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            if tag.is_empty() || tag.chars().count() > MAX_TAG_CHARS {
                continue;
            }
            let key = tag.to_lowercase();
            if keys.insert(key) {
                seen.push(tag.to_string());
                if seen.len() >= limit {
                    return seen;
                }
            }
        }
    }
    seen
}

pub fn extract_chapter_titles(description: Option<&str>, limit: usize) -> Vec<String> {
    let Some(desc) = description else { return Vec::new() };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw_line in desc.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.chars().count() > 200 {
            continue;
        }
        let Some(caps) = chapter_re().captures(line) else { continue };
        let label_raw = caps.name("label").map(|m| m.as_str()).unwrap_or("");
        let label = url_re().replace_all(label_raw, "").trim_matches(|c: char| " -–—:|".contains(c)).to_string();
        if label.chars().count() < 2 {
            continue;
        }
        let key = label.to_lowercase();
        if seen.insert(key) {
            out.push(truncate_chars(&label, MAX_TAG_CHARS));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn is_noise_line(line: &str) -> bool {
    let stripped = line.trim();
    if stripped.is_empty() {
        return true;
    }
    if url_re().is_match(stripped) && url_re().find(stripped).map(|m| m.as_str()) == Some(stripped) {
        return true;
    }
    if bare_url_re().is_match(stripped) {
        return true;
    }
    if chapter_re().is_match(stripped) {
        return true;
    }
    if stripped.chars().all(|c| "#-–—=*_ \t".contains(c)) {
        return true;
    }
    let lower = stripped.to_lowercase();
    lower.starts_with("subscribe")
        || lower.starts_with("follow me")
        || lower.starts_with("patreon")
        || lower.starts_with("sponsor")
}

pub fn first_meaningful_lines(description: Option<&str>, count: usize) -> Vec<String> {
    let Some(desc) = description else { return Vec::new() };
    let mut out = Vec::new();
    for raw_line in desc.lines() {
        if is_noise_line(raw_line) {
            continue;
        }
        let line = url_re().replace_all(raw_line, "").trim().to_string();
        if line.is_empty() {
            continue;
        }
        out.push(truncate_chars(&line, MAX_TITLE_CHARS));
        if out.len() >= count {
            break;
        }
    }
    out
}

pub fn build_indexed_text(
    title: &str,
    description: Option<&str>,
    channel_title: Option<&str>,
    extra_hashtags: Option<&[String]>,
) -> IndexedText {
    let title = truncate_chars(&normalize_ws(title), MAX_TITLE_CHARS);
    let mut hashtags = extract_hashtags(&[Some(title.as_str()), description], 20);
    if let Some(extra) = extra_hashtags {
        for tag in extra {
            let key = tag.to_lowercase();
            if !hashtags.iter().any(|h| h.to_lowercase() == key) {
                hashtags.push(tag.clone());
            }
        }
    }
    let chapters = extract_chapter_titles(description, MAX_CHAPTERS);
    let lead = first_meaningful_lines(description, 2);
    let mut parts = vec![title];
    if !hashtags.is_empty() {
        parts.push(hashtags.iter().map(|h| format!("#{h}")).collect::<Vec<_>>().join(" "));
    }
    if !chapters.is_empty() {
        parts.push(chapters.join(" "));
    }
    if !lead.is_empty() {
        parts.push(lead.join(" "));
    }
    if let Some(ct) = channel_title {
        let ct = normalize_ws(ct);
        if !ct.is_empty() {
            parts.push(ct);
        }
    }
    let text = truncate_chars(&normalize_ws(&parts.join(" ")), MAX_TEXT_CHARS);
    IndexedText { text, hashtags, chapter_titles: chapters }
}
