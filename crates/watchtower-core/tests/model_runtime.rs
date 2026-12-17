use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use watchtower_core::model::{ModelFile, ModelManager};

#[derive(Clone)]
enum Mode {
    Normal,
    Corrupt,
    Slow,
}

#[derive(Clone)]
struct Server {
    addr: std::net::SocketAddr,
    files: Arc<HashMap<String, Vec<u8>>>,
    requests: Arc<Mutex<Vec<(String, Option<String>)>>>,
    mode: Arc<Mutex<Mode>>,
}

impl Server {
    async fn start(files: HashMap<String, Vec<u8>>, mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = Self {
            addr,
            files: Arc::new(files),
            requests: Arc::new(Mutex::new(Vec::new())),
            mode: Arc::new(Mutex::new(mode)),
        };
        let this = server.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let this = this.clone();
                tokio::spawn(async move {
                    let _ = this.handle(stream).await;
                });
            }
        });
        server
    }

    fn base(&self, name: &str) -> String {
        format!("http://{}/{name}", self.addr)
    }

    fn set_mode(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }

    fn request_log(&self) -> Vec<(String, Option<String>)> {
        self.requests.lock().unwrap().clone()
    }

    async fn handle(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut buf = vec![0u8; 8192];
        let mut read = 0usize;
        loop {
            let n = stream.read(&mut buf[read..]).await?;
            if n == 0 { return Ok(()); }
            read += n;
            if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") { break; }
            if read == buf.len() { break; }
        }
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        let mut lines = request.lines();
        let first = lines.next().unwrap_or("");
        let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut range = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("range") {
                    range = Some(v.trim().to_string());
                }
            }
        }
        self.requests.lock().unwrap().push((path.clone(), range.clone()));
        let rel = path.trim_start_matches('/').split_once('/').map(|(_, r)| r).unwrap_or("");
        let mode = self.mode.lock().unwrap().clone();
        match mode {
            Mode::Corrupt => {
                let body = b"corrupted bytes from bad mirror";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).await?;
                stream.write_all(body).await?;
                Ok(())
            }
            Mode::Normal | Mode::Slow => {
                let Some(body) = self.files.get(rel).cloned() else {
                    let head = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    stream.write_all(head.as_bytes()).await?;
                    return Ok(());
                };
                let total = body.len();
                let mut start = 0usize;
                let mut partial = false;
                if let Some(r) = range {
                    if let Some(rest) = r.strip_prefix("bytes=") {
                        if let Some(first) = rest.split('-').next().and_then(|v| v.parse::<usize>().ok()) {
                            if first < total {
                                start = first;
                                partial = true;
                            } else {
                                let head = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                                stream.write_all(head.as_bytes()).await?;
                                return Ok(());
                            }
                        }
                    }
                }
                if partial {
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{total}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        total - 1,
                        total - start
                    );
                    stream.write_all(head.as_bytes()).await?;
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        total - start
                    );
                    stream.write_all(head.as_bytes()).await?;
                }
                let payload = &body[start..];
                if matches!(mode, Mode::Slow) {
                    for chunk in payload.chunks(64) {
                        if stream.write_all(chunk).await.is_err() {
                            return Ok(());
                        }
                        let _ = stream.flush().await;
                        tokio::time::sleep(Duration::from_millis(80)).await;
                    }
                } else {
                    stream.write_all(payload).await?;
                }
                Ok(())
            }
        }
    }
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn manifest_for(files: &HashMap<String, Vec<u8>>) -> Vec<ModelFile> {
    let mut out: Vec<ModelFile> = files
        .iter()
        .map(|(rel, bytes)| ModelFile {
            rel_path: rel.clone(),
            size: bytes.len() as u64,
            sha256: sha(bytes),
        })
        .collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

fn sample_files() -> HashMap<String, Vec<u8>> {
    let mut files = HashMap::new();
    files.insert("onnx/tiny.onnx".to_string(), b"tiny-onnx-model-bytes-0123456789".to_vec());
    files.insert("tokenizer.json".to_string(), b"{\"tokenizer\":true,\"items\":[]}".to_vec());
    files.insert("config.json".to_string(), b"{\"dim\":8}".to_vec());
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumable_download_uses_range_and_verifies_files() {
    let files = sample_files();
    let manifest = manifest_for(&files);
    let tmp = tempfile::tempdir().unwrap();
    let model_dir = tmp.path().join("models/gte");

    // Pre-seed a partial download with the first 10 bytes of the big file.
    let big = model_dir.join("onnx/tiny.onnx");
    tokio::fs::create_dir_all(big.parent().unwrap()).await.unwrap();
    let expected = files.get("onnx/tiny.onnx").unwrap().clone();
    tokio::fs::write(model_dir.join("onnx/tiny.onnx.part"), &expected[..10])
        .await
        .unwrap();

    let server = Server::start(files.clone(), Mode::Normal).await;
    let manager = Arc::new(ModelManager::with_manifest(
        model_dir.clone(),
        vec![server.base("primary")],
        manifest,
    ));
    manager.start_download();
    manager.wait_for_task().await;
    let status = manager.status().await;
    assert!(status.ready, "status: {status:?}");
    assert_eq!(status.state, "ready");
    assert_eq!(status.downloaded_bytes, status.total_bytes);
    for (rel, bytes) in &files {
        assert_eq!(&std::fs::read(model_dir.join(rel)).unwrap(), bytes, "{rel}");
        assert!(!model_dir.join(format!("{rel}.part")).exists());
    }
    assert!(model_dir.join(".verified.json").is_file());
    let requests = server.request_log();
    let big_req = requests.iter().find(|(path, _)| path.ends_with("onnx/tiny.onnx")).unwrap();
    assert_eq!(big_req.1.as_deref(), Some("bytes=10-"));
    // Re-checking a verified directory does not touch the network.
    let before = requests.len();
    let refreshed = manager.refresh().await;
    assert!(refreshed.ready);
    assert_eq!(server.request_log().len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_primary_falls_back_to_next_mirror() {
    let files = sample_files();
    let manifest = manifest_for(&files);
    let tmp = tempfile::tempdir().unwrap();
    let bad = Server::start(files.clone(), Mode::Corrupt).await;
    let good = Server::start(files.clone(), Mode::Normal).await;
    let manager = Arc::new(ModelManager::with_manifest(
        tmp.path().join("model"),
        vec![bad.base("primary"), good.base("mirror")],
        manifest,
    ));
    manager.start_download();
    manager.wait_for_task().await;
    let status = manager.status().await;
    assert!(status.ready, "status after fallback: {status:?}");
    assert!(!bad.request_log().is_empty());
    assert!(!good.request_log().is_empty());
    assert_eq!(
        std::fs::read(tmp.path().join("model/onnx/tiny.onnx")).unwrap(),
        files["onnx/tiny.onnx"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_download_preserves_partial_bytes() {
    let big = vec![b'z'; 4096];
    let mut files = HashMap::new();
    files.insert("onnx/big.bin".to_string(), big.clone());
    let manifest = manifest_for(&files);
    let tmp = tempfile::tempdir().unwrap();
    let model_dir = tmp.path().join("model");
    let server = Server::start(files.clone(), Mode::Slow).await;
    let manager = Arc::new(ModelManager::with_manifest(
        model_dir.clone(),
        vec![server.base("slow")],
        manifest,
    ));
    manager.start_download();
    // Wait until at least one chunk has been written.
    let part_path = model_dir.join("onnx/big.bin.part");
    let mut saw_partial = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if std::fs::metadata(&part_path).map(|m| m.len() > 0).unwrap_or(false) {
            saw_partial = true;
            break;
        }
    }
    assert!(saw_partial, "expected partial file to appear before cancel");
    manager.cancel_and_wait().await;
    let status = manager.status().await;
    assert!(!status.ready);
    assert!(!status.state.starts_with("ready"));
    assert!(status.error.as_deref().unwrap_or("").contains("cancelled"));
    assert!(!model_dir.join("onnx/big.bin").exists());
    let partial_len = std::fs::metadata(&part_path).unwrap().len() as usize;
    assert!(partial_len > 0 && partial_len < big.len());
    assert_eq!(std::fs::read(&part_path).unwrap(), &big[..partial_len]);

    // Switching the mirror back to fast lets the retained .part finish.
    server.set_mode(Mode::Normal);
    manager.start_download();
    manager.wait_for_task().await;
    let status = manager.status().await;
    assert!(status.ready, "status after resume: {status:?}");
    assert_eq!(std::fs::read(model_dir.join("onnx/big.bin")).unwrap(), big);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_local_model_is_atomic_and_rejects_corrupt_source() {
    let files = sample_files();
    let manifest = manifest_for(&files);
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    for (rel, bytes) in &files {
        let path = source.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let target = tmp.path().join("installed/model");
    let manager = Arc::new(ModelManager::with_manifest(target.clone(), Vec::new(), manifest.clone()));
    let status = manager.import_local(&source).await.unwrap();
    assert!(status.ready);
    assert!(target.join("onnx/tiny.onnx").is_file());

    // A corrupt source must fail without damaging the installed copy.
    let bad_source = tmp.path().join("bad-source");
    std::fs::create_dir_all(&bad_source).unwrap();
    for (rel, bytes) in &files {
        let path = bad_source.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut data = bytes.clone();
        if rel == "config.json" { data[0] = b'X'; }
        std::fs::write(path, data).unwrap();
    }
    let err = manager.import_local(&bad_source).await.unwrap_err();
    assert!(err.to_string().contains("failed verification"), "{err}");
    assert!(manager.refresh().await.ready);
    assert_eq!(std::fs::read(target.join("config.json")).unwrap(), files["config.json"]);

    // Missing files also fail clearly.
    let empty = tmp.path().join("empty-source");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(manager.import_local(&empty).await.is_err());
    assert!(Path::new(&target).join("tokenizer.json").is_file());
}
