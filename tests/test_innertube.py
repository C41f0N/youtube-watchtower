"""Offline parser tests for the InnerTube `next` response.

The four renderer shapes are the highest-risk part of the extractor: YouTube
A/B-tests them, and a missing branch makes related lists come back silently
empty (NewPipe hit exactly this in July 2025). These tests pin all four.
"""

from app.extractors.base import parse_count, parse_duration, parse_seconds, runs_text
from app.extractors.innertube import InnerTubeExtractor


def _payload() -> dict:
    return {
        "videoDetails": {"title": "Fallback title", "lengthSeconds": "600"},
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {
                    "results": [
                        {
                            "videoPrimaryInfoRenderer": {
                                "title": {"runs": [{"text": "Kant explained"}]},
                                "dateText": {"simpleText": "Premiered Mar 5, 2024"},
                                "viewCount": {
                                    "videoViewCountRenderer": {
                                        "viewCount": {"simpleText": "1,234,567 views"}
                                    }
                                },
                            }
                        },
                        {
                            "videoSecondaryInfoRenderer": {
                                "attributedDescription": {"content": "A description"},
                                "owner": {
                                    "videoOwnerRenderer": {
                                        "title": {"runs": [{"text": "Philosophy Tube"}]},
                                        "navigationEndpoint": {
                                            "browseEndpoint": {"browseId": "UCphilosophy"}
                                        },
                                    }
                                },
                            }
                        },
                    ]
                },
                "secondaryResults": {
                    "secondaryResults": {
                        "results": [
                            {
                                "compactVideoRenderer": {
                                    "videoId": "compact0001",
                                    "title": {"simpleText": "Compact related"},
                                    "lengthText": {"simpleText": "12:34"},
                                    "publishedTimeText": {"simpleText": "3 months ago"},
                                    "viewCountText": {"simpleText": "45K views"},
                                    "shortBylineText": {
                                        "runs": [
                                            {
                                                "text": "Some Channel",
                                                "navigationEndpoint": {
                                                    "browseEndpoint": {"browseId": "UCsome"}
                                                },
                                            }
                                        ]
                                    },
                                    "thumbnailOverlays": [
                                        {"thumbnailOverlayTimeStatusRenderer": {"style": "DEFAULT"}}
                                    ],
                                }
                            },
                            {
                                "lockupViewModel": {
                                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                                    "contentId": "lockup00001",
                                    "metadata": {
                                        "lockupMetadataViewModel": {
                                            "title": {"content": "Lockup related"},
                                            "metadata": {
                                                "contentMetadataViewModel": {
                                                    "metadataRows": [
                                                        {
                                                            "metadataParts": [
                                                                {
                                                                    "text": {
                                                                        "content": "Lockup Channel"
                                                                    }
                                                                }
                                                            ]
                                                        }
                                                    ]
                                                }
                                            },
                                        }
                                    },
                                }
                            },
                            {
                                "compactRadioRenderer": {
                                    "playlistId": "RDmix123",
                                    "title": {"simpleText": "Auto-generated mix"},
                                }
                            },
                            {
                                "compactPlaylistRenderer": {
                                    "playlistId": "PLabc",
                                    "title": {"simpleText": "A playlist"},
                                }
                            },
                            {
                                "lockupViewModel": {
                                    "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST",
                                    "contentId": "PLlockup",
                                    "metadata": {
                                        "lockupMetadataViewModel": {
                                            "title": {"content": "Lockup playlist"}
                                        }
                                    },
                                }
                            },
                        ]
                    }
                },
            }
        },
    }


def test_parse_parent_metadata():
    video = InnerTubeExtractor().parse("parent00001", _payload())
    assert video.title == "Kant explained"
    assert video.description == "A description"
    assert video.channel_title == "Philosophy Tube"
    assert video.channel_id == "UCphilosophy"
    assert video.view_count == 1_234_567
    assert video.duration_s == 600
    assert video.published_at is not None
    assert video.published_at.year == 2024
    assert video.published_approx is False


def test_parse_related_handles_all_shapes():
    video = InnerTubeExtractor().parse("parent00001", _payload())
    ids = {c.video_id: c for c in video.related}

    # compactVideoRenderer
    assert "compact0001" in ids
    assert ids["compact0001"].title == "Compact related"
    assert ids["compact0001"].duration_s == 754
    assert ids["compact0001"].view_count == 45_000
    assert ids["compact0001"].channel_id == "UCsome"
    assert ids["compact0001"].published_approx is True

    # lockupViewModel (the shape that broke NewPipe)
    assert "lockup00001" in ids
    assert ids["lockup00001"].title == "Lockup related"

    # compactRadioRenderer kept as a mix marker
    assert "mix:RDmix123" in ids
    assert ids["mix:RDmix123"].source == "mix"

    # playlists are dropped entirely
    assert "PLabc" not in ids
    assert "PLlockup" not in ids


def test_parse_related_lockup_current_live_shape():
    """The shape YouTube actually serves today: no compactVideoRenderer at all.

    Everything — channel, views, age, duration — lives under different keys
    than the classic renderer, so this test pins the real paths.
    """
    payload = {
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {"results": {"contents": [], "trackingParams": "x"}},
                "secondaryResults": {
                    "secondaryResults": {
                        "results": [
                            {
                                "lockupViewModel": {
                                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                                    "contentId": "live0000001",
                                    "contentImage": {
                                        "thumbnailViewModel": {
                                            "overlays": [
                                                {
                                                    "thumbnailBottomOverlayViewModel": {
                                                        "badges": [
                                                            {
                                                                "thumbnailBadgeViewModel": {
                                                                    "text": "4:04"
                                                                }
                                                            }
                                                        ]
                                                    }
                                                }
                                            ]
                                        }
                                    },
                                    "metadata": {
                                        "lockupMetadataViewModel": {
                                            "title": {"content": "Live shape title"},
                                            "metadata": {
                                                "contentMetadataViewModel": {
                                                    "metadataRows": [
                                                        {
                                                            "metadataParts": [
                                                                {
                                                                    "text": {
                                                                        "content": "a-ha"
                                                                    }
                                                                }
                                                            ]
                                                        },
                                                        {
                                                            "metadataParts": [
                                                                {
                                                                    "text": {"content": "2.5B"},
                                                                    "accessibilityLabel": "2.5 billion views",
                                                                },
                                                                {
                                                                    "text": {"content": "6d ago"},
                                                                    "accessibilityLabel": "6 days ago",
                                                                },
                                                            ]
                                                        },
                                                    ]
                                                }
                                            },
                                        }
                                    },
                                }
                            }
                        ]
                    }
                },
            }
        }
    }

    video = InnerTubeExtractor().parse("parent00001", payload)
    assert len(video.related) == 1
    candidate = video.related[0]
    assert candidate.video_id == "live0000001"
    assert candidate.title == "Live shape title"
    assert candidate.channel_title == "a-ha"
    assert candidate.channel_id is None  # the live shape dropped browseId
    assert candidate.duration_s == 244
    assert candidate.view_count == 2_500_000_000
    assert candidate.published_at is not None
    assert candidate.published_approx is True


def test_parse_raises_on_missing_contents():
    import pytest

    from app.extractors.base import ExtractorError

    with pytest.raises(ExtractorError):
        InnerTubeExtractor().parse("x", {})


def test_parse_count_formats():
    assert parse_count("1,234 views") == 1234
    assert parse_count("1.2M views") == 1_200_000
    assert parse_count("3.4B views") == 3_400_000_000
    assert parse_count("No views") is None
    assert parse_count(None) is None


def test_parse_count_word_multipliers_from_accessibility_labels():
    assert parse_count("14 million views") == 14_000_000
    assert parse_count("1.4 billion views") == 1_400_000_000
    assert parse_count("45 thousand views") == 45_000
    assert parse_count("950 views") == 950


def test_parse_duration_formats():
    assert parse_duration("12:34") == 754
    assert parse_duration("1:02:03") == 3723
    assert parse_duration("600") is None
    assert parse_seconds("600") == 600


def test_runs_text_variants():
    assert runs_text({"simpleText": "a"}) == "a"
    assert runs_text({"runs": [{"text": "a"}, {"text": "b"}]}) == "ab"
    assert runs_text({"content": "c"}) == "c"
    assert runs_text(None) is None
