from app.extract.title_text import (
    build_indexed_text,
    extract_chapter_titles,
    extract_hashtags,
    first_meaningful_lines,
    normalize_title_for_dedupe,
)


def test_extract_hashtags_from_title_and_description():
    tags = extract_hashtags("Best #lofi mix #Study", "more #lofi and #chill")
    assert tags == ["lofi", "Study", "chill"]


def test_extract_hashtags_dedupes_case_insensitively():
    assert extract_hashtags("#Lofi #lofi #LOFI") == ["Lofi"]


def test_extract_hashtags_supports_non_latin():
    tags = extract_hashtags("#日本語 の #動画")
    assert "日本語" in tags and "動画" in tags


def test_extract_chapter_titles():
    description = """Great lecture
00:00 Introduction
01:23 Kant's categorical imperative
12:45 Questions
https://example.com
"""
    assert extract_chapter_titles(description) == [
        "Introduction",
        "Kant's categorical imperative",
        "Questions",
    ]


def test_extract_chapter_titles_ignores_non_chapters():
    assert extract_chapter_titles("no timestamps here\njust text") == []


def test_first_meaningful_lines_skips_urls_and_boilerplate():
    description = """https://example.com
Subscribe to my channel
The real subtitle line
Second line of substance
Third line
"""
    assert first_meaningful_lines(description) == ["The real subtitle line", "Second line of substance"]


def test_build_indexed_text_orders_title_first():
    text = build_indexed_text(
        "Kant explained",
        "00:00 Intro\n01:00 Categorical imperative\nSome lead text",
        channel_title="Philosophy Tube",
    )
    assert text.text.startswith("Kant explained")
    assert "Categorical imperative" in text.text
    assert text.chapter_titles == ["Intro", "Categorical imperative"]


def test_build_indexed_text_truncates():
    text = build_indexed_text("x" * 1000)
    assert len(text.text) <= 512


def test_normalize_title_for_dedupe():
    assert normalize_title_for_dedupe("Hello, World! 2024") == "hello world 2024"
    assert normalize_title_for_dedupe("HELLO   world") == "hello world"
