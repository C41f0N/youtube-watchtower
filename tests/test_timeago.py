from datetime import UTC, datetime

from app.extract.timeago import parse_absolute, parse_any, parse_relative

NOW = datetime(2026, 6, 1, tzinfo=UTC)


def test_parse_relative_units():
    assert parse_relative("3 months ago", now=NOW).year == 2026
    assert parse_relative("2 years ago", now=NOW).year == 2024
    assert parse_relative("1 hour ago", now=NOW).hour == 23


def test_parse_relative_with_prefix():
    assert parse_relative("Streamed 2 years ago", now=NOW).year == 2024
    assert parse_relative("Premiered 1 day ago", now=NOW).day == 31


def test_parse_relative_word_numbers():
    assert parse_relative("a year ago", now=NOW).year == 2025


def test_parse_relative_compact_lockup_form():
    assert parse_relative("6d ago", now=NOW).day == 26
    assert parse_relative("2h ago", now=NOW).hour == 22
    assert parse_relative("3mo ago", now=NOW).month == 3


def test_parse_relative_rejects_garbage():
    assert parse_relative("not a date", now=NOW) is None
    assert parse_relative(None, now=NOW) is None


def test_parse_absolute_iso():
    parsed = parse_absolute("2024-03-05T10:00:00Z")
    assert parsed is not None and parsed.year == 2024


def test_parse_any_flags_approximation():
    exact, approx = parse_any("2024-03-05")
    assert exact is not None and approx is False

    approx_dt, is_approx = parse_any("3 weeks ago", now=NOW)
    assert approx_dt is not None and is_approx is True
