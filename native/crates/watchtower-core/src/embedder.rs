use anyhow::{anyhow, Result};
use async_trait::async_trait;
use blake2::digest::consts::U8;
use blake2::{Blake2b, Digest};
use ort::session::Session;
use ort::value::Tensor;
use std::sync::Mutex;
use regex::Regex;
use sha2::Sha256;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokenizers::Tokenizer;
use unicode_normalization::UnicodeNormalization;

#[async_trait]
pub trait Embedder: Send + Sync {
    fn name(&self) -> &str;
    fn dim(&self) -> usize;
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>>;
    fn embed_text_hash(&self, text: &str) -> String;
}

// --- hashing embedder (dev/tests/fallback) ---------------------------------

type Blake2b64 = Blake2b<U8>;

fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[\w\u{00c0}-\u{024f}\u{0370}-\u{03ff}\u{0400}-\u{04ff}\u{0590}-\u{05ff}\u{0600}-\u{06ff}\u{0900}-\u{097f}\u{3040}-\u{30ff}\u{4e00}-\u{9fff}\u{ac00}-\u{d7af}]+").unwrap()
    })
}

fn hash_to_index(token: &str, dim: usize) -> usize {
    let mut hasher = Blake2b64::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    (u64::from_be_bytes(bytes) as usize) % dim
}

pub fn normalize_vector(vector: &mut [f32]) {
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm != 0.0 {
        for v in vector.iter_mut() {
            *v /= norm;
        }
    }
}

pub fn truncate_and_normalize(vector: &[f32], dim: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; dim];
    let take = dim.min(vector.len());
    out[..take].copy_from_slice(&vector[..take]);
    normalize_vector(&mut out);
    out
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

pub fn mean_vector(vectors: &[Vec<f32>]) -> Result<Vec<f32>> {
    if vectors.is_empty() {
        return Err(anyhow!("mean_vector requires at least one vector"));
    }
    let dim = vectors[0].len();
    let mut out = vec![0.0f32; dim];
    for v in vectors {
        for (i, x) in v.iter().take(dim).enumerate() {
            out[i] += *x;
        }
    }
    for x in out.iter_mut() {
        *x /= vectors.len() as f32;
    }
    normalize_vector(&mut out);
    Ok(out)
}

pub fn ewma(old: Option<&[f32]>, new: &[f32], alpha: f32) -> Vec<f32> {
    match old {
        Some(old) if !old.is_empty() => {
            let dim = old.len().min(new.len());
            let mut out = vec![0.0f32; dim];
            for i in 0..dim {
                out[i] = (1.0 - alpha) * old[i] + alpha * new[i];
            }
            normalize_vector(&mut out);
            out
        }
        _ => {
            let mut out = new.to_vec();
            normalize_vector(&mut out);
            out
        }
    }
}

pub struct HashingEmbedder {
    name: String,
    dim: usize,
}

impl HashingEmbedder {
    pub fn new(dim: usize) -> Self {
        Self { name: "hashing".to_string(), dim }
    }
    fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; self.dim];
        let normalized: String = text.nfkc().collect::<String>().to_lowercase();
        let tokens: Vec<&str> = token_re().find_iter(&normalized).map(|m| m.as_str()).collect();
        if tokens.is_empty() {
            return vector;
        }
        for token in tokens {
            vector[hash_to_index(token, self.dim)] += 1.0;
            let chars: Vec<char> = token.chars().collect();
            for n in [3usize, 4usize] {
                if chars.len() < n {
                    continue;
                }
                for i in 0..=chars.len() - n {
                    let gram: String = chars[i..i + n].iter().collect();
                    vector[hash_to_index(&gram, self.dim)] += 0.35;
                }
            }
        }
        normalize_vector(&mut vector);
        vector
    }
}

#[async_trait]
impl Embedder for HashingEmbedder {
    fn name(&self) -> &str { &self.name }
    fn dim(&self) -> usize { self.dim }
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|t| self.embed_one(t)).collect())
    }
    fn embed_text_hash(&self, text: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(format!("{}:{}:{}", self.name, self.dim, text).as_bytes());
        hex::encode(&hasher.finalize()[..16])
    }
}

// --- ONNX embedder ----------------------------------------------------------

struct OnnxState {
    session: Session,
    tokenizer: Tokenizer,
}

pub struct OnnxEmbedder {
    name: String,
    model_name: String,
    model_dir: PathBuf,
    dim: usize,
    batch_size: usize,
    version: i64,
    max_length: usize,
    threads: usize,
    state: Arc<Mutex<Option<Arc<Mutex<OnnxState>>>>>,
}

fn ort_env() -> Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<ort::environment::Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init()
        .with_name("watchtower")
        .with_telemetry(false)
        .build()
        .map_err(|e| anyhow!("ort init: {e}"))?;
    let _ = ENV.set(env);
    Ok(ENV.get().unwrap())
}

impl OnnxEmbedder {
    pub fn new(model_name: &str, model_dir: PathBuf, dim: usize, batch_size: usize, version: i64) -> Result<Self> {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(4);
        // ONNX Runtime is initialised lazily on first inference so the app can
        // open the model-setup screen (and download/import the model) even
        // before the native ORT library or model files are available.
        Ok(Self {
            name: format!("onnx:{model_name}"),
            model_name: model_name.to_string(),
            model_dir,
            dim,
            batch_size,
            version,
            max_length: 512,
            threads,
            state: Arc::new(Mutex::new(None)),
        })
    }

    pub fn model_dir(&self) -> &PathBuf { &self.model_dir }
}

#[async_trait]
impl Embedder for OnnxEmbedder {
    fn name(&self) -> &str { &self.name }
    fn dim(&self) -> usize { self.dim }

    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        // Load lazily in blocking pool so tokenizer/model parse doesn't stall runtime.
        let state = self.state.clone();
        let this = OnnxProxy {
            name: self.name.clone(),
            model_name: self.model_name.clone(),
            model_dir: self.model_dir.clone(),
            dim: self.dim,
            batch_size: self.batch_size,
            version: self.version,
            max_length: self.max_length,
            threads: self.threads,
            state,
        };
        tokio::task::spawn_blocking(move || this.embed_sync_blocking(texts)).await?
    }

    fn embed_text_hash(&self, text: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(format!("{}:{}:{}:{}", self.name, self.version, self.dim, text).as_bytes());
        hex::encode(&hasher.finalize()[..16])
    }
}

// A cloneable proxy that can move into spawn_blocking. Shares the same state cell.
struct OnnxProxy {
    name: String,
    model_name: String,
    model_dir: PathBuf,
    dim: usize,
    batch_size: usize,
    version: i64,
    max_length: usize,
    threads: usize,
    state: Arc<Mutex<Option<Arc<Mutex<OnnxState>>>>>,
}

impl OnnxProxy {
    fn load(&self) -> Result<Arc<Mutex<OnnxState>>> {
        if let Some(state) = self.state.lock().unwrap().clone() {
            return Ok(state);
        }
        let onnx_path = self.model_dir.join("onnx/model_int8.onnx");
        if !onnx_path.is_file() {
            return Err(anyhow!("int8 ONNX model not found at {}", onnx_path.display()));
        }
        let env = ort_env()?;
        let tokenizer_path = self.model_dir.join("tokenizer.json");
        let tokenizer = tokenizers::from_file(&tokenizer_path)
            .map_err(|e| anyhow!("load tokenizer {}: {e}", tokenizer_path.display()))?;
        let session = Session::builder(env)
            .map_err(|e| anyhow!("session builder: {e}"))?
            .with_intra_threads(self.threads)
            .map_err(|e| anyhow!("intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| anyhow!("inter threads: {e}"))?
            .commit_from_file(&onnx_path)
            .map_err(|e| anyhow!("load ONNX model {}: {e}", onnx_path.display()))?;
        let state = Arc::new(Mutex::new(OnnxState { session, tokenizer }));
        *self.state.lock().unwrap() = Some(state.clone());
        Ok(state)
    }

    fn embed_sync_blocking(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let _ = (&self.name, &self.model_name, self.batch_size, self.version);
        let state = self.load()?;
        let mut guard = state.lock().unwrap();
        let st = &mut *guard;
        let options = tokenizers::EncodeOptions::default()
            .with_truncation(tokenizers::TruncationParams::new(self.max_length));
        let mut encodings = Vec::with_capacity(texts.len());
        for text in &texts {
            let encoded = st
                .tokenizer
                .encode(text.as_str(), &options)
                .wait()
                .map_err(|e| anyhow!("tokenize: {e}"))?;
            let first = encoded
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("tokenizer returned no encoding"))?;
            encodings.push(first.ids().to_vec());
        }
        let mut order: Vec<usize> = (0..encodings.len()).collect();
        order.sort_by_key(|&i| encodings[i].len());
        let mut out = vec![Vec::new(); texts.len()];
        let mut hidden: Option<usize> = None;
        for chunk in order.chunks(self.batch_size) {
            let width = chunk.iter().map(|&i| encodings[i].len()).max().unwrap_or(0);
            let mut input_ids = vec![1i64; chunk.len() * width];
            let mut attention = vec![0i64; chunk.len() * width];
            for (row, &index) in chunk.iter().enumerate() {
                for (col, &id) in encodings[index].iter().enumerate() {
                    input_ids[row * width + col] = id as i64;
                    attention[row * width + col] = 1;
                }
            }
            let ids_tensor = Tensor::from_array((vec![chunk.len() as i64, width as i64], input_ids))
                .map_err(|e| anyhow!("input tensor: {e}"))?;
            let mask_tensor = Tensor::from_array((vec![chunk.len() as i64, width as i64], attention))
                .map_err(|e| anyhow!("mask tensor: {e}"))?;
            let outputs = st
                .session
                .run(ort::inputs![
                    "input_ids" => ids_tensor,
                    "attention_mask" => mask_tensor
                ])
                .map_err(|e| anyhow!("onnx run: {e}"))?;
            if outputs.len() == 0 {
                return Err(anyhow!("model returned no outputs"));
            }
            let value = outputs.get("sentence_embedding").unwrap_or(&outputs[0]);
            let (shape, data) = value
                .try_extract_tensor::<f32>()
                .map_err(|e| anyhow!("extract sentence_embedding: {e}"))?;
            let raw: &[f32] = data;
            let total = raw.len() / chunk.len().max(1);
            hidden = Some(total);
            let dim_total = total;
            for (row, &index) in chunk.iter().enumerate() {
                let start = row * dim_total;
                let end = start + dim_total;
                if end > raw.len() {
                    return Err(anyhow!("unexpected embedding shape: {shape:?}"));
                }
                out[index] = truncate_and_normalize(&raw[start..end], self.dim);
            }
        }
        let _ = hidden;
        Ok(out)
    }
}

pub fn make_embedder(settings: &crate::config::Settings, model_dir: PathBuf) -> Result<Arc<dyn Embedder>> {
    if settings.embed_provider == "hashing" {
        return Ok(Arc::new(HashingEmbedder::new(settings.embed_dim)));
    }
    if settings.embed_provider == "onnx" || settings.embed_provider == "onnx-int8" {
        Ok(Arc::new(OnnxEmbedder::new(
            &settings.embed_model,
            model_dir,
            settings.embed_dim,
            settings.embed_batch,
            settings.embed_version,
        )?))
    } else {
        Err(anyhow!("unknown embed provider: {}", settings.embed_provider))
    }
}
