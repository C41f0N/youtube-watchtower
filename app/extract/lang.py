"""Cheap, dependency-free language guess.

Not a replacement for fasttext lid.176 — but lid.176 is a 126 MB download and
this is free. Good enough to populate the `lang` filter and to give the crawler
a rough language signal. Script detection is exact; Latin-script languages are
guessed by stopword voting and may be wrong on short titles.
"""

from __future__ import annotations

import unicodedata

_SCRIPT_RANGES = (
    ("han", 0x4E00, 0x9FFF, "zh"),
    ("hiragana", 0x3040, 0x309F, "ja"),
    ("katakana", 0x30A0, 0x30FF, "ja"),
    ("hangul", 0xAC00, 0xD7AF, "ko"),
    ("cyrillic", 0x0400, 0x04FF, "ru"),
    ("arabic", 0x0600, 0x06FF, "ar"),
    ("hebrew", 0x0590, 0x05FF, "he"),
    ("devanagari", 0x0900, 0x097F, "hi"),
    ("thai", 0x0E00, 0x0E7F, "th"),
    ("greek", 0x0370, 0x03FF, "el"),
    ("armenian", 0x0530, 0x058F, "hy"),
    ("georgian", 0x10A0, 0x10FF, "ka"),
)

_STOPWORDS: dict[str, set[str]] = {
    "en": {"the", "and", "you", "this", "that", "with", "how", "what", "for", "from", "your"},
    "es": {"el", "la", "los", "las", "que", "como", "para", "con", "una", "por", "del"},
    "fr": {"le", "la", "les", "des", "que", "pour", "avec", "dans", "une", "est", "sur"},
    "de": {"der", "die", "das", "und", "mit", "für", "wie", "ein", "eine", "ist", "auf"},
    "pt": {"o", "a", "os", "as", "que", "como", "para", "com", "uma", "por", "do"},
    "it": {"il", "lo", "la", "che", "come", "per", "con", "una", "sono", "del", "gli"},
    "nl": {"de", "het", "een", "van", "en", "dat", "voor", "met", "op", "is", "niet"},
    "id": {"yang", "dan", "untuk", "dengan", "ini", "itu", "dari", "tidak", "akan"},
    "tr": {"ve", "bir", "bu", "için", "ile", "olarak", "daha", "çok", "gibi"},
    "vi": {"và", "của", "là", "có", "cho", "một", "những", "được", "không"},
    "pl": {"i", "w", "na", "z", "do", "się", "nie", "jest", "jak", "dla"},
    "sv": {"och", "att", "det", "som", "för", "med", "är", "på", "inte"},
}

_LATIN_STOPWORDS = {k: v for k, v in _STOPWORDS.items()}


def _script_counts(text: str) -> dict[str, int]:
    counts: dict[str, int] = {}
    for ch in text:
        cp = ord(ch)
        for name, lo, hi, _ in _SCRIPT_RANGES:
            if lo <= cp <= hi:
                counts[name] = counts.get(name, 0) + 1
                break
    return counts


def guess_lang(text: str | None) -> str:
    if not text:
        return "und"
    counts = _script_counts(text)
    if counts:
        name = max(counts, key=counts.get)
        for sname, _, _, lang in _SCRIPT_RANGES:
            if sname == name:
                # Han-only text: could be Chinese or Japanese. If any kana, ja wins.
                if name == "han" and counts.get("hiragana", 0) + counts.get("katakana", 0) > 0:
                    return "ja"
                # Cyrillic is ambiguous (ru/uk/bg/sr); default to ru.
                return lang

    normalized = unicodedata.normalize("NFKC", text).casefold()
    words = {w.strip(".,!?¿¡()[]\"'") for w in normalized.split()}
    if not words:
        return "und"

    best_lang = "und"
    best_hits = 0
    for lang, stopwords in _LATIN_STOPWORDS.items():
        hits = len(words & stopwords)
        if hits > best_hits:
            best_hits = hits
            best_lang = lang
    if best_hits >= 1:
        return best_lang
    return "en" if _looks_latin(normalized) else "und"


def _looks_latin(text: str) -> bool:
    latin = 0
    other = 0
    for ch in text:
        if not ch.isalpha():
            continue
        if "LATIN" in unicodedata.name(ch, ""):
            latin += 1
        else:
            other += 1
    return latin > other
