use unicode_normalization::UnicodeNormalization;

pub fn guess_lang(text: Option<&str>) -> String {
    let Some(text) = text else { return "und".to_string() };
    if text.is_empty() {
        return "und".to_string();
    }
    let mut han = 0usize;
    let mut hiragana = 0usize;
    let mut katakana = 0usize;
    let mut hangul = 0usize;
    let mut cyrillic = 0usize;
    let mut arabic = 0usize;
    let mut hebrew = 0usize;
    let mut devanagari = 0usize;
    let mut thai = 0usize;
    let mut greek = 0usize;
    let mut armenian = 0usize;
    let mut georgian = 0usize;
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x4E00..=0x9FFF).contains(&cp) { han += 1; }
        else if (0x3040..=0x309F).contains(&cp) { hiragana += 1; }
        else if (0x30A0..=0x30FF).contains(&cp) { katakana += 1; }
        else if (0xAC00..=0xD7AF).contains(&cp) { hangul += 1; }
        else if (0x0400..=0x04FF).contains(&cp) { cyrillic += 1; }
        else if (0x0600..=0x06FF).contains(&cp) { arabic += 1; }
        else if (0x0590..=0x05FF).contains(&cp) { hebrew += 1; }
        else if (0x0900..=0x097F).contains(&cp) { devanagari += 1; }
        else if (0x0E00..=0x0E7F).contains(&cp) { thai += 1; }
        else if (0x0370..=0x03FF).contains(&cp) { greek += 1; }
        else if (0x0530..=0x058F).contains(&cp) { armenian += 1; }
        else if (0x10A0..=0x10FF).contains(&cp) { georgian += 1; }
    }
    let scripts = [
        ("han", han), ("hiragana", hiragana), ("katakana", katakana), ("hangul", hangul),
        ("cyrillic", cyrillic), ("arabic", arabic), ("hebrew", hebrew), ("devanagari", devanagari),
        ("thai", thai), ("greek", greek), ("armenian", armenian), ("georgian", georgian),
    ];
    if let Some((name, _)) = scripts.iter().max_by_key(|(_, count)| *count).filter(|(_, c)| *c > 0) {
        return match *name {
            "han" => {
                if hiragana + katakana > 0 { "ja" } else { "zh" }
            }
            "hiragana" | "katakana" => "ja",
            "hangul" => "ko",
            "cyrillic" => "ru",
            "arabic" => "ar",
            "hebrew" => "he",
            "devanagari" => "hi",
            "thai" => "th",
            "greek" => "el",
            "armenian" => "hy",
            "georgian" => "ka",
            _ => "und",
        }
        .to_string();
    }

    let normalized: String = text.nfkc().collect::<String>().to_lowercase();
    let words: Vec<&str> = normalized
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| ".,!?¿¡()[]\"'".contains(c)))
        .collect();
    if words.is_empty() {
        return "und".to_string();
    }
    const STOPWORDS: &[(&str, &[&str])] = &[
        ("en", &["the", "and", "you", "this", "that", "with", "how", "what", "for", "from", "your"]),
        ("es", &["el", "la", "los", "las", "que", "como", "para", "con", "una", "por", "del"]),
        ("fr", &["le", "la", "les", "des", "que", "pour", "avec", "dans", "une", "est", "sur"]),
        ("de", &["der", "die", "das", "und", "mit", "für", "wie", "ein", "eine", "ist", "auf"]),
        ("pt", &["o", "a", "os", "as", "que", "como", "para", "com", "uma", "por", "do"]),
        ("it", &["il", "lo", "la", "che", "come", "per", "con", "una", "sono", "del", "gli"]),
        ("nl", &["de", "het", "een", "van", "en", "dat", "voor", "met", "op", "is", "niet"]),
        ("id", &["yang", "dan", "untuk", "dengan", "ini", "itu", "dari", "tidak", "akan"]),
        ("tr", &["ve", "bir", "bu", "için", "ile", "olarak", "daha", "çok", "gibi"]),
        ("vi", &["và", "của", "là", "có", "cho", "một", "những", "được", "không"]),
        ("pl", &["i", "w", "na", "z", "do", "się", "nie", "jest", "jak", "dla"]),
        ("sv", &["och", "att", "det", "som", "för", "med", "är", "på", "inte"]),
    ];
    let mut best_lang = "und";
    let mut best_hits = 0usize;
    for (lang, stop) in STOPWORDS {
        let hits = words.iter().filter(|w| stop.contains(w)).count();
        if hits > best_hits {
            best_hits = hits;
            best_lang = lang;
        }
    }
    if best_hits >= 1 {
        return best_lang.to_string();
    }
    let mut latin = 0usize;
    let mut other = 0usize;
    for ch in normalized.chars() {
        if !ch.is_alphabetic() { continue; }
        let cp = ch as u32;
        if (0x0041..=0x024F).contains(&cp) || (0x1E00..=0x1EFF).contains(&cp) {
            latin += 1;
        } else {
            other += 1;
        }
    }
    if latin > other { "en".to_string() } else { "und".to_string() }
}
