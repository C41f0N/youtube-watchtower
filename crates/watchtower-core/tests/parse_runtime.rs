use chrono::{TimeZone, Utc};
use serde_json::json;
use watchtower_core::extractors::{
    parse_count, parse_duration, parse_rss, uploads_playlist_id, InnerTubeExtractor, PipedExtractor,
};

const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015"
      xmlns:media="http://search.yahoo.com/mrss/"
      xmlns="http://www.w3.org/2005/Atom">
  <title>Test Channel</title>
  <entry>
    <id>yt:video:abc123</id>
    <yt:videoId>abc123</yt:videoId>
    <yt:channelId>UC123</yt:channelId>
    <title>  First video  </title>
    <published>2024-01-02T03:04:05+00:00</published>
    <media:statistics views="12345"/>
  </entry>
  <entry>
    <id>yt:video:old</id>
    <yt:videoId>old</yt:videoId>
    <title>Old video</title>
    <published>2023-01-01T00:00:00+00:00</published>
  </entry>
</feed>"#;

#[test]
fn rss_parsing_filters_by_since_and_maps_fields() {
    let since = Utc.with_ymd_and_hms(2023, 6, 1, 0, 0, 0).unwrap();
    let entries = parse_rss(RSS, Some(since)).unwrap();
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e["video_id"], "abc123");
    assert_eq!(e["title"], "First video");
    assert_eq!(e["channel_id"], "UC123");
    assert_eq!(e["channel_title"], "Test Channel");
    assert_eq!(e["view_count"], 12345);
    assert_eq!(e["published_approx"], false);
    assert!(e["published_at"].as_str().unwrap().starts_with("2024-01-02T03:04:05"));
    assert!(parse_rss("<not-xml", None).is_err());
    assert_eq!(uploads_playlist_id("UCxyz", false), "UULFxyz");
    assert_eq!(uploads_playlist_id("UCxyz", true), "UUxyz");
}

#[test]
fn count_duration_and_video_id_parsers() {
    assert_eq!(parse_duration(Some("1:02:03")), Some(3723));
    assert_eq!(parse_duration(Some("4:20")), Some(260));
    assert_eq!(parse_duration(Some("not-a-duration")), None);
    assert_eq!(parse_count(Some("1.2M views")), Some(1_200_000));
    assert_eq!(parse_count(Some("No views")), None);
    assert_eq!(parse_count(Some("1,234 views")), Some(1234));
}

#[test]
fn innertube_payload_parsing_includes_related_and_owner() {
    let payload = json!({
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {"results": [
                    {"videoPrimaryInfoRenderer": {
                        "title": {"runs": [{"text": "Parent "}, {"text": "Video"}]},
                        "dateText": {"simpleText": "2 days ago"},
                        "viewCount": {"videoViewCountRenderer": {"viewCount": {"simpleText": "1.2K views"}}}
                    }},
                    {"videoSecondaryInfoRenderer": {
                        "attributedDescription": {"content": "Description text"},
                        "owner": {"videoOwnerRenderer": {
                            "title": {"runs": [{"text": "Owner"}]},
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCowner"}}
                        }}
                    }}
                ]},
                "secondaryResults": {"secondaryResults": {"results": [
                    {"compactVideoRenderer": {
                        "videoId": "child1",
                        "title": {"simpleText": "Child One"},
                        "lengthText": {"simpleText": "1:00"},
                        "publishedTimeText": {"simpleText": "1 day ago"},
                        "viewCountText": {"simpleText": "500 views"},
                        "shortBylineText": {"runs": [{
                            "text": "Other",
                            "navigationEndpoint": {"browseEndpoint": {"browseId": "UCother"}}
                        }]},
                        "thumbnailOverlays": [{"thumbnailOverlayTimeStatusRenderer": {"style": "SHORTS"}}]
                    }},
                    {"compactRadioRenderer": {"playlistId": "PL1", "title": {"simpleText": "Mix"}}}
                ]}}
            }
        },
        "videoDetails": {"lengthSeconds": "321", "title": "Fallback"}
    });
    let ex = InnerTubeExtractor::new("en", "US", 0.0, 5.0).unwrap();
    let expanded = ex.parse("parent1", &payload).unwrap();
    assert_eq!(expanded.title, "Parent Video");
    assert_eq!(expanded.description.as_deref(), Some("Description text"));
    assert_eq!(expanded.channel_id.as_deref(), Some("UCowner"));
    assert_eq!(expanded.channel_title.as_deref(), Some("Owner"));
    assert_eq!(expanded.duration_s, Some(321));
    assert_eq!(expanded.view_count, Some(1200));
    assert_eq!(expanded.related.len(), 2);
    assert_eq!(expanded.related[0].video_id, "child1");
    assert!(expanded.related[0].is_short);
    assert_eq!(expanded.related[0].duration_s, Some(60));
    assert_eq!(expanded.related[1].video_id, "mix:PL1");
}

#[test]
fn piped_payload_parsing() {
    let payload = json!({
        "title": "Piped Title",
        "description": "Piped desc",
        "uploadDate": "2024-03-04T05:06:07Z",
        "uploaderUrl": "/channel/UCpipe",
        "uploader": "Piped Channel",
        "duration": 90,
        "views": 1000,
        "isShort": false,
        "relatedStreams": [
            {"url": "/watch?v=childp", "title": "Child Piped", "uploaderUrl": "/channel/UCpipe",
             "uploaderName": "Piped Channel", "duration": 12, "uploaded": 1700000000, "views": 42}
        ]
    });
    let ex = PipedExtractor::new("http://127.0.0.1:1", 0.0, 5.0).unwrap();
    let expanded = ex.parse("pp", &payload).unwrap();
    assert_eq!(expanded.title, "Piped Title");
    assert_eq!(expanded.channel_id.as_deref(), Some("UCpipe"));
    assert_eq!(expanded.duration_s, Some(90));
    assert_eq!(expanded.related.len(), 1);
    assert_eq!(expanded.related[0].video_id, "childp");
    assert_eq!(expanded.related[0].channel_id.as_deref(), Some("UCpipe"));
    assert_eq!(expanded.related[0].published_at.unwrap().timestamp(), 1700000000);
}
