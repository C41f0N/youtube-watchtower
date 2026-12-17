use chrono::{DateTime, TimeZone, Utc};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde_json::Value;
use std::io::{Read, Write};

pub fn now_ts() -> i64 {
    Utc::now().timestamp()
}

pub fn to_ts(value: Option<DateTime<Utc>>) -> Option<i64> {
    value.map(|v| v.timestamp())
}

pub fn from_ts(value: Option<i64>) -> Option<DateTime<Utc>> {
    value.map(|v| Utc.timestamp_opt(v, 0).single().unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap()))
}

pub fn iso_ts(value: Option<i64>) -> Option<String> {
    from_ts(value).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false))
}

pub fn encode_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

pub fn decode_json_list(value: Option<&str>) -> Vec<String> {
    match value.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

pub fn decode_json_object(value: Option<&str>) -> serde_json::Map<String, Value> {
    match value.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

pub fn compress_text(text: Option<&str>) -> Option<Vec<u8>> {
    let text = text?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    if encoder.write_all(text.as_bytes()).is_err() {
        return Some(text.as_bytes().to_vec());
    }
    encoder.finish().ok()
}

pub fn decompress_text(blob: Option<Vec<u8>>) -> Option<String> {
    let bytes = blob?;
    let mut decoder = ZlibDecoder::new(&bytes[..]);
    let mut out = String::new();
    match decoder.read_to_string(&mut out) {
        Ok(_) => Some(out),
        Err(_) => Some(String::from_utf8_lossy(&bytes).to_string()),
    }
}

pub fn encode_vector(vector: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vector.len() * 4);
    for v in vector {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_vector(blob: Option<&[u8]>) -> Option<Vec<f32>> {
    let bytes = blob?;
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(out)
}
