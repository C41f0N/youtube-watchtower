use serde_json::Value;
use std::path::PathBuf;
use watchtower_core::embedder::{truncate_and_normalize, Embedder, HashingEmbedder, OnnxEmbedder};
use watchtower_core::vectors::quantize;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed_parity.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("read fixture")).expect("parse fixture")
}

#[tokio::test]
async fn hashing_embedder_matches_python_fixture() {
    let fx = fixture();
    let h = &fx["hashing"];
    let dim = h["dim"].as_u64().unwrap() as usize;
    let texts: Vec<String> = h["texts"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let embedder = HashingEmbedder::new(dim);
    let vectors = embedder.embed(texts.clone()).await.unwrap();
    let expected = h["vectors"].as_array().unwrap();
    for (i, (got, exp)) in vectors.iter().zip(expected).enumerate() {
        let exp: Vec<f32> = exp.as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
        assert_eq!(got.len(), exp.len(), "text {i} len");
        for (j, (a, b)) in got.iter().zip(exp.iter()).enumerate() {
            assert!((a - b).abs() < 1e-6, "text {i} dim {j}: {a} != {b}");
        }
    }
    let hashes = h["hashes"].as_array().unwrap();
    for (text, exp) in texts.iter().zip(hashes) {
        assert_eq!(&embedder.embed_text_hash(text), exp.as_str().unwrap(), "hash {text}");
    }
}

#[tokio::test]
async fn onnx_embedder_matches_python_fixture() {
    let fx = fixture();
    let model = PathBuf::from(fx["model"].as_str().unwrap());
    if !model.join("onnx/model_int8.onnx").is_file() {
        eprintln!("skipping ONNX parity: local HF model snapshot not present at {}", model.display());
        return;
    }
    let texts: Vec<String> = fx["texts"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let embedder = OnnxEmbedder::new("onnx-community/gte-multilingual-base", model, 512, 8, 1).unwrap();
    assert_eq!(embedder.name(), "onnx:onnx-community/gte-multilingual-base");
    let vectors = embedder.embed(texts.clone()).await.unwrap();
    let expected = fx["vectors"].as_array().unwrap();
    let quantized = fx["quantized"].as_array().unwrap();
    let hashes = fx["hashes"].as_array().unwrap();
    let mut max_diff = 0.0f32;
    let mut quant_mismatches = 0usize;
    for (i, ((got, exp), exp_q)) in vectors.iter().zip(expected).zip(quantized).enumerate() {
        let exp_v: Vec<f32> = exp.as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
        assert_eq!(got.len(), 512);
        let mut dot = 0.0f64;
        for (j, (a, b)) in got.iter().zip(exp_v.iter()).enumerate() {
            let diff = (a - b).abs();
            max_diff = max_diff.max(diff);
            dot += (*a as f64) * (*b as f64);
            assert!(diff < 2e-3, "text {i} dim {j}: rust {a} python {b}");
        }
        assert!(dot > 0.9999, "text {i} cosine {dot}");
        // Cross-check Rust truncation on Python's 512-d vector too.
        let trunc = truncate_and_normalize(&exp_v, 512);
        for (a, b) in trunc.iter().zip(exp_v.iter()) { assert!((a - b).abs() < 1e-6); }
        let q = quantize(got);
        let exp_q: Vec<i8> = exp_q.as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i8).collect();
        assert_eq!(q.len(), exp_q.len());
        let mm = q.iter().zip(exp_q.iter()).filter(|(a, b)| a != b).count();
        if mm > 0 {
            eprintln!("text {i}: {mm} quantized mismatches (max diff {max_diff}), max abs delta {:?}",
                q.iter().zip(exp_q.iter()).map(|(a,b)| (*a as i16 - *b as i16).abs()).max());
        }
        quant_mismatches += mm;
    }
    assert!(quant_mismatches <= 5, "quantized parity mismatches: {quant_mismatches}");
    for (text, exp) in texts.iter().zip(hashes) {
        assert_eq!(&embedder.embed_text_hash(text), exp.as_str().unwrap());
    }
    eprintln!("ONNX parity ok: max_abs_diff={max_diff}, quant_mismatches={quant_mismatches}");
}
