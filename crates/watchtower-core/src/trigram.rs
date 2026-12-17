use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\w+").unwrap())
}

pub fn trigrams(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for word in word_re().find_iter(&text.to_lowercase()) {
        let w = word.as_str();
        let padded: Vec<char> = format!("  {} ", w).chars().collect();
        if padded.len() >= 3 {
            for i in 0..=padded.len() - 3 {
                let gram: String = padded[i..i + 3].iter().collect();
                out.insert(gram);
            }
        }
    }
    out
}

pub fn similarity(left: &str, right: &str) -> f64 {
    let a = trigrams(left);
    let b = trigrams(right);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = a.intersection(&b).count();
    if shared == 0 {
        return 0.0;
    }
    shared as f64 / (a.len() + b.len() - shared) as f64
}

pub fn query_tokens(query: &str, min_length: usize) -> Vec<String> {
    word_re()
        .find_iter(query)
        .map(|m| m.as_str().to_string())
        .filter(|token| token.chars().count() >= min_length)
        .collect()
}

pub fn fts_query(query: &str, min_length: usize) -> Option<String> {
    let tokens = query_tokens(query, min_length);
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

pub fn rank(
    query: &str,
    rows: &[(String, String)],
    threshold: f64,
    limit: usize,
) -> Vec<(String, f64)> {
    if rows.is_empty() {
        return Vec::new();
    }
    let query_trigrams = trigrams(query);
    if query_trigrams.is_empty() {
        return Vec::new();
    }
    let denominator = query_trigrams.len() as f64;
    let mut scored: Vec<(String, f64, usize)> = Vec::new();
    for (video_id, title) in rows {
        let title_trigrams = trigrams(title);
        if title_trigrams.is_empty() {
            continue;
        }
        let shared = query_trigrams.intersection(&title_trigrams).count();
        if shared == 0 {
            continue;
        }
        let score = shared as f64 / denominator;
        if score < threshold {
            continue;
        }
        scored.push((video_id.clone(), score, title.chars().count()));
    }
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.2.cmp(&b.2))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(id, score, _)| (id, score))
        .collect()
}
