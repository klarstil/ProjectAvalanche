//! Dev data sync: pulls the staged `GameData` mirror from the Mac's `tvos-bundler dev-data` server into the app's
//! Caches folder, downloading only files whose BLAKE3 differs from the last sync.
//!
//! The module is platform-free (`std` sockets and files), so `tvos.rs` runs the same code on the Apple TV and the
//! Simulator, and the host tests run it against a local stub server.
//!
//! The tree under `root` mirrors `Stage/GameData` (`big/`, `disc/`, `Cache/Textures/`, `DLC/`, `Odr/`, `content.tsv`,
//! `setup.json`). `.sync.tsv` is the last synced manifest (its header's generation); `.parts/` holds downloads until
//! they verify.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use ssx_content::devdata::{self, DevManifest, Entry};
use ssx_content::hash::ContentHash;

/// The environment variable that enables dev data: a URL, or `off` / `0` / `false` to disable it.
pub const ENV: &str = "SSX_DEV_DATA";
/// The file in the app bundle (written by `tvos-bundler dev` / `xcode --dev-data`) that names the server.
pub const CONFIG_FILE: &str = "devdata.json";
const STATE_FILE: &str = ".sync.tsv";
const PARTS_DIR: &str = ".parts";
const WORKERS: usize = 4;
const ATTEMPTS: usize = 3;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

/// What a sync did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// The manifest generation now mirrored (hex BLAKE3).
    pub generation: String,
    /// Files in the manifest.
    pub checked: usize,
    /// Files downloaded and verified this sync.
    pub downloaded: usize,
    /// Bytes downloaded.
    pub downloaded_bytes: u64,
    /// Files kept because the last sync already had their hash and they are on disk.
    pub kept: usize,
    /// Stale local files removed because the manifest no longer lists them.
    pub removed: usize,
}

/// The dev-data URL: `SSX_DEV_DATA` (a URL, or `off`/`0`/`false` to disable), else the bundle's `devdata.json`.
pub fn configured_url(resources: &Path) -> Result<Option<String>> {
    if let Some(value) = std::env::var_os(ENV) {
        let text = value.to_string_lossy().trim().to_string();
        if matches!(text.as_str(), "off" | "0" | "false") {
            return Ok(None);
        }
        if !text.is_empty() {
            return Ok(Some(text));
        }
    }
    let path = resources.join(CONFIG_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    parse_config(&text).map(Some).with_context(|| format!("{} is not a dev-data config", path.display()))
}

/// Parses `{"url": "http://host:port"}`.
pub fn parse_config(text: &str) -> Result<String> {
    let value: serde_json::Value = serde_json::from_str(text).context("the dev-data config is not JSON")?;
    let url = value.get("url").and_then(|v| v.as_str()).context("the dev-data config has no string \"url\"")?;
    let url = url.trim().trim_end_matches('/');
    if !url.starts_with("http://") {
        bail!("the dev-data url {url:?} must be http://host:port");
    }
    Ok(url.to_string())
}

/// Mirrors `url`'s manifest into `root`, downloading only the entries whose local copy is missing or stale.
pub fn sync(url: &str, root: &Path) -> Result<SyncReport> {
    let endpoint = Endpoint::parse(url)?;
    let mut conn = Connection::connect(&endpoint, url)?;
    let manifest_text = conn
        .get_text(&endpoint, "/manifest")
        .with_context(|| format!("fetching /manifest from {url}: is `tvos-bundler dev-data` running on the Mac?"))?;
    let manifest = DevManifest::parse(&manifest_text)
        .map_err(|e| anyhow!("the manifest from {url} is malformed: {e}"))?;

    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let parts = root.join(PARTS_DIR);
    let _ = fs::remove_dir_all(&parts);
    fs::create_dir_all(&parts).with_context(|| format!("creating {}", parts.display()))?;

    let state = load_state(root);
    let mut to_fetch: Vec<(String, Entry)> = Vec::new();
    let mut kept = 0usize;
    for (rel, entry) in &manifest.entries {
        let local_size = fs::metadata(root.join(rel)).ok().map(|m| m.len());
        let local_ok = local_size == Some(entry.size);
        let known = state
            .as_ref()
            .and_then(|s| s.entries.get(rel))
            .is_some_and(|old| old.hash == entry.hash);
        if local_ok && known {
            kept += 1;
        } else {
            to_fetch.push((rel.clone(), entry.clone()));
        }
    }

    let total = to_fetch.len();
    let mut downloaded_bytes = 0u64;
    if total > 0 {
        ssx_core::eprintln!(
            "devdata: fetching {} of {} file(s) from {url}",
            total,
            manifest.entries.len()
        );
        let queue = Mutex::new(to_fetch);
        let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let done = AtomicUsize::new(0);
        let done_bytes = AtomicU64::new(0);
        let workers = WORKERS.min(total);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut conn: Option<Connection> = None;
                    loop {
                        if !failures.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                            break;
                        }
                        let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
                        let Some((rel, entry)) = next else { break };
                        if entry.size >= 8 * 1024 * 1024 {
                            ssx_core::eprintln!("devdata: fetching {rel} ({})", mean_bytes(entry.size));
                        }
                        match fetch_with_retries(&endpoint, url, &mut conn, root, &parts, &rel, &entry) {
                            Ok(()) => {
                                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                                let bytes = done_bytes.fetch_add(entry.size, Ordering::Relaxed) + entry.size;
                                if n.is_multiple_of(250) || n == total {
                                    ssx_core::eprintln!(
                                        "devdata: {n}/{total} file(s), {}",
                                        mean_bytes(bytes)
                                    );
                                }
                            }
                            Err(e) => {
                                failures.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{e:#}"));
                                break;
                            }
                        }
                    }
                });
            }
        });
        let failures = failures.into_inner().unwrap_or_else(|e| e.into_inner());
        let _ = fs::remove_dir_all(&parts);
        if !failures.is_empty() {
            bail!("devdata: sync from {url} failed: {}", failures.join("; "));
        }
        downloaded_bytes = done_bytes.load(Ordering::Relaxed);
    } else {
        let _ = fs::remove_dir_all(&parts);
    }

    let removed = remove_extra_files(root, &manifest)?;
    write_state(root, &manifest)?;
    Ok(SyncReport {
        generation: manifest.generation.to_string(),
        checked: manifest.entries.len(),
        downloaded: total,
        downloaded_bytes,
        kept,
        removed,
    })
}

fn mean_bytes(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
    } else {
        format!("{:.1} kB", bytes as f64 / 1024.0)
    }
}

fn load_state(root: &Path) -> Option<DevManifest> {
    let text = fs::read_to_string(root.join(STATE_FILE)).ok()?;
    DevManifest::parse(&text).ok()
}

fn write_state(root: &Path, manifest: &DevManifest) -> Result<()> {
    let tmp = root.join(format!("{STATE_FILE}.tmp-{}", std::process::id()));
    fs::write(&tmp, manifest.to_text()).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, root.join(STATE_FILE)).with_context(|| format!("writing {}", root.join(STATE_FILE).display()))
}

/// Removes files under `root` the manifest does not list (stale entries from a previous sync), leaving the state file
/// and the `.parts` scratch folder alone.
fn remove_extra_files(root: &Path, manifest: &DevManifest) -> Result<usize> {
    let mut files = Vec::new();
    collect_relative(root, Path::new(""), &mut files)?;
    let mut removed = 0usize;
    for rel in files {
        if manifest.entries.contains_key(&rel) {
            continue;
        }
        let path = root.join(&rel);
        match fs::remove_file(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing stale {}", path.display())),
        }
    }
    Ok(removed)
}

fn collect_relative(dir: &Path, prefix: &Path, out: &mut Vec<String>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
    }
    .with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries {
        let name = entry.file_name();
        let child = prefix.join(&name);
        let path = dir.join(&name);
        let meta = entry.metadata().with_context(|| format!("reading {}", path.display()))?;
        if meta.is_dir() {
            if child == Path::new(PARTS_DIR) {
                continue;
            }
            collect_relative(&path, &child, out)?;
        } else if meta.is_file() {
            let rel = child.to_string_lossy().replace('\\', "/");
            if rel == STATE_FILE {
                continue;
            }
            out.push(rel);
        }
    }
    Ok(())
}

fn fetch_with_retries(
    endpoint: &Endpoint,
    url: &str,
    conn: &mut Option<Connection>,
    root: &Path,
    parts: &Path,
    rel: &str,
    entry: &Entry,
) -> Result<()> {
    let part = parts.join(format!("{}.part", ContentHash::of(rel.as_bytes())));
    let mut last = String::new();
    for attempt in 0..ATTEMPTS {
        if conn.is_none() {
            match Connection::connect(endpoint, url) {
                Ok(fresh) => *conn = Some(fresh),
                Err(e) => {
                    last = format!("{e:#}");
                    if attempt + 1 < ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(300 * (attempt as u64 + 1)));
                    }
                    continue;
                }
            }
        }
        let result = fetch_file(conn.as_mut().expect("connected above"), endpoint, rel, &part, entry);
        match result {
            Ok(()) => {
                let target = root.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
                }
                if let Err(e) = fs::rename(&part, &target) {
                    let _ = fs::remove_file(&part);
                    return Err(e).with_context(|| format!("installing {}", target.display()));
                }
                if conn.as_ref().is_some_and(|c| c.closed) {
                    *conn = None;
                }
                return Ok(());
            }
            Err(e) => {
                let _ = fs::remove_file(&part);
                *conn = None;
                last = format!("{e:#}");
                if attempt + 1 < ATTEMPTS {
                    std::thread::sleep(Duration::from_millis(300 * (attempt as u64 + 1)));
                }
            }
        }
    }
    bail!("{rel}: {last}")
}

fn fetch_file(conn: &mut Connection, endpoint: &Endpoint, rel: &str, part: &Path, entry: &Entry) -> Result<()> {
    let head = conn.request(endpoint, &format!("/file/{}", devdata::encode_path(rel)))?;
    if head.status != 200 {
        bail!("the server answered {} for {rel}", head.status);
    }
    let Some(len) = head.content_length else {
        bail!("the server sent no Content-Length for {rel}");
    };
    if len != entry.size {
        bail!("{rel}: the server says {len} bytes, the manifest {}", entry.size);
    }
    let mut file = fs::File::create(part).with_context(|| format!("creating {}", part.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut remaining = len;
    let mut buf = vec![0u8; 1 << 16];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = conn.reader.read(&mut buf[..want]).with_context(|| format!("reading {rel}"))?;
        if n == 0 {
            bail!("{rel}: the connection closed early ({remaining} of {len} bytes missing)");
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).with_context(|| format!("writing {}", part.display()))?;
        remaining -= n as u64;
    }
    file.flush().with_context(|| format!("writing {}", part.display()))?;
    let hash = ContentHash(*hasher.finalize().as_bytes());
    if hash != entry.hash {
        bail!("{rel}: downloaded hash {hash} does not match the manifest {}", entry.hash);
    }
    Ok(())
}

struct Endpoint {
    host: String,
    port: u16,
    host_header: String,
}

impl Endpoint {
    fn parse(url: &str) -> Result<Self> {
        let url = url.trim().trim_end_matches('/');
        let Some(rest) = url.strip_prefix("http://") else {
            bail!("the dev-data url {url:?} must be http://host:port");
        };
        let authority = rest.split('/').next().unwrap_or(rest);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), port.parse::<u16>().map_err(|e| anyhow!("bad port in {url:?}: {e}"))?),
            None => (authority.to_string(), 80),
        };
        if host.is_empty() || authority.contains('/') {
            bail!("the dev-data url {url:?} must be http://host:port");
        }
        Ok(Self { host, port, host_header: authority.to_string() })
    }

    fn describe(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

struct Connection {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    closed: bool,
}

struct Head {
    status: u16,
    content_length: Option<u64>,
}

impl Connection {
    fn connect(endpoint: &Endpoint, url: &str) -> Result<Self> {
        let addrs = (endpoint.host.as_str(), endpoint.port)
            .to_socket_addrs()
            .with_context(|| format!("resolving {}", endpoint.describe()))?;
        let mut last = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(IO_TIMEOUT)).context("setting the read timeout")?;
                    stream.set_write_timeout(Some(IO_TIMEOUT)).context("setting the write timeout")?;
                    let reader = BufReader::new(stream.try_clone().context("cloning the socket")?);
                    return Ok(Self { reader, writer: stream, closed: false });
                }
                Err(e) => last = Some(e),
            }
        }
        let detail = last.map_or_else(|| "no address resolved".to_string(), |e| e.to_string());
        Err(anyhow!(
            "cannot reach the dev-data server at {url} ({detail}); start it with `tvos-bundler dev-data` on the Mac"
        ))
    }

    fn request(&mut self, endpoint: &Endpoint, target: &str) -> Result<Head> {
        let request = format!(
            "GET {target} HTTP/1.1\r\nHost: {}\r\nConnection: keep-alive\r\n\r\n",
            endpoint.host_header
        );
        self.writer.write_all(request.as_bytes()).context("sending the request")?;
        self.writer.flush().context("sending the request")?;
        let mut line = String::new();
        self.reader.read_line(&mut line).context("reading the response line")?;
        let status = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| anyhow!("bad HTTP response line {:?}", line.trim()))?;
        let mut content_length: Option<u64> = None;
        let mut close = false;
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).context("reading the response headers")?;
            if n == 0 {
                bail!("the server closed the connection in the response headers");
            }
            let header = line.trim_end_matches(['\r', '\n']);
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse::<u64>().ok();
                } else if name.trim().eq_ignore_ascii_case("connection") {
                    close = value.trim().eq_ignore_ascii_case("close");
                }
            }
        }
        self.closed = close;
        Ok(Head { status, content_length })
    }

    fn get_text(&mut self, endpoint: &Endpoint, target: &str) -> Result<String> {
        let head = self.request(endpoint, target)?;
        if head.status != 200 {
            bail!("the server answered {} for {target}", head.status);
        }
        let Some(len) = head.content_length else {
            bail!("the server sent no Content-Length for {target}");
        };
        if len > MAX_MANIFEST_BYTES {
            bail!("{target} is {len} bytes, over the {MAX_MANIFEST_BYTES} byte cap");
        }
        let mut body = vec![0u8; len as usize];
        self.reader.read_exact(&mut body).with_context(|| format!("reading {target}"))?;
        String::from_utf8(body).map_err(|e| anyhow!("{target} is not UTF-8: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::thread::JoinHandle;

    /// A tiny keep-alive HTTP/1.1 server serving a manifest and files, with a request log.
    struct Stub {
        port: u16,
        declared: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        served: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        requests: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        accept: Option<JoinHandle<()>>,
    }

    impl Stub {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let declared: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
            let served: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::new(Mutex::new(BTreeMap::new()));
            let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let accept = {
                let declared = Arc::clone(&declared);
                let served = Arc::clone(&served);
                let requests = Arc::clone(&requests);
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let declared = Arc::clone(&declared);
                                let served = Arc::clone(&served);
                                let requests = Arc::clone(&requests);
                                let stop = Arc::clone(&stop);
                                std::thread::spawn(move || handle_stub(stream, &declared, &served, &requests, &stop));
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                            Err(_) => break,
                        }
                    }
                })
            };
            Self { port, declared, served, requests, stop, accept: Some(accept) }
        }

        fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn set_file(&self, rel: &str, bytes: &[u8]) {
            self.declared.lock().unwrap().insert(rel.to_string(), bytes.to_vec());
            self.served.lock().unwrap().insert(rel.to_string(), bytes.to_vec());
        }

        /// The manifest lists `declared`; the file endpoint serves other bytes (a broken server).
        fn corrupt_file(&self, rel: &str, served_bytes: &[u8]) {
            self.served.lock().unwrap().insert(rel.to_string(), served_bytes.to_vec());
        }

        fn remove_file(&self, rel: &str) {
            self.declared.lock().unwrap().remove(rel);
            self.served.lock().unwrap().remove(rel);
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for Stub {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.accept.take() {
                let _ = handle.join();
            }
        }
    }

    fn handle_stub(
        stream: TcpStream,
        declared: &Mutex<BTreeMap<String, Vec<u8>>>,
        served: &Mutex<BTreeMap<String, Vec<u8>>>,
        requests: &Mutex<Vec<String>>,
        stop: &AtomicBool,
    ) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let Ok(read_half) = stream.try_clone() else { return };
        let mut reader = BufReader::new(read_half);
        let mut writer = stream;
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let request = line.trim().to_string();
            if request.is_empty() {
                continue;
            }
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let target = request.split_whitespace().nth(1).unwrap_or("").to_string();
            requests.lock().unwrap().push(target.clone());
            let (status, body): (&str, Vec<u8>) = if target == "/manifest" {
                let entries = declared
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(rel, bytes)| {
                        (rel.clone(), Entry { size: bytes.len() as u64, hash: ContentHash::of(bytes) })
                    })
                    .collect();
                ("200 OK", DevManifest::from_entries(entries).to_text().into_bytes())
            } else if let Some(encoded) = target.strip_prefix("/file/") {
                match devdata::decode_path(encoded) {
                    Ok(rel) => match served.lock().unwrap().get(&rel) {
                        Some(bytes) => ("200 OK", bytes.clone()),
                        None => ("404 Not Found", b"not found\n".to_vec()),
                    },
                    Err(_) => ("400 Bad Request", b"bad path\n".to_vec()),
                }
            } else {
                ("404 Not Found", b"not found\n".to_vec())
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                body.len()
            );
            if writer.write_all(header.as_bytes()).is_err() || writer.write_all(&body).is_err() {
                break;
            }
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("avalanche-devdata-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn read(root: &Path, rel: &str) -> Vec<u8> {
        fs::read(root.join(rel)).unwrap()
    }

    #[test]
    fn cold_sync_then_a_warm_sync_downloads_nothing() {
        let stub = Stub::start();
        stub.set_file("big/a.bin", b"four");
        stub.set_file("disc/data/common/fmv/boot.vp6", &vec![7u8; 64 * 1024]);
        stub.set_file("dlc/title updates/x.dat", b"five5");
        let root = temp_root("cold");

        let first = sync(&stub.url(), &root).unwrap();
        assert_eq!(first.checked, 3);
        assert_eq!(first.downloaded, 3);
        assert_eq!(first.kept, 0);
        assert_eq!(first.removed, 0);
        assert_eq!(read(&root, "big/a.bin"), b"four");
        assert_eq!(read(&root, "disc/data/common/fmv/boot.vp6"), vec![7u8; 64 * 1024]);
        assert_eq!(read(&root, "dlc/title updates/x.dat"), b"five5");
        assert!(root.join(".sync.tsv").is_file());
        assert!(!root.join(".parts").exists());

        let before = stub.requests().len();
        let second = sync(&stub.url(), &root).unwrap();
        assert_eq!(second.generation, first.generation);
        assert_eq!(second.downloaded, 0);
        assert_eq!(second.kept, 3);
        assert_eq!(second.removed, 0);
        let requests = stub.requests();
        assert!(requests[before + 1..].iter().all(|r| r == "/manifest"), "{:?}", &requests[before..]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_changed_manifest_fetches_only_the_changed_and_new_files_and_removes_orphans() {
        let stub = Stub::start();
        stub.set_file("big/a.bin", b"one");
        stub.set_file("big/b.bin", b"two");
        stub.set_file("disc/movie.vp6", b"movie");
        let root = temp_root("changed");
        sync(&stub.url(), &root).unwrap();

        stub.set_file("big/a.bin", b"one changed");
        stub.remove_file("disc/movie.vp6");
        stub.set_file("big/new.bin", b"new");
        let before = stub.requests().len();
        let report = sync(&stub.url(), &root).unwrap();
        assert_eq!(report.checked, 3);
        assert_eq!(report.downloaded, 2);
        assert_eq!(report.kept, 1);
        assert_eq!(report.removed, 1);
        assert_eq!(read(&root, "big/a.bin"), b"one changed");
        assert_eq!(read(&root, "big/b.bin"), b"two");
        assert_eq!(read(&root, "big/new.bin"), b"new");
        assert!(!root.join("disc/movie.vp6").exists(), "the orphan was removed");
        let requests = stub.requests();
        let files: Vec<&String> = requests[before..].iter().filter(|r| r.starts_with("/file/")).collect();
        assert_eq!(files.len(), 2, "{files:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_local_file_is_fetched_again_with_the_same_generation() {
        let stub = Stub::start();
        stub.set_file("big/a.bin", b"one");
        stub.set_file("big/b.bin", b"two");
        let root = temp_root("missing");
        let first = sync(&stub.url(), &root).unwrap();
        fs::remove_file(root.join("big/b.bin")).unwrap();
        let again = sync(&stub.url(), &root).unwrap();
        assert_eq!(again.generation, first.generation);
        assert_eq!(again.downloaded, 1);
        assert_eq!(again.kept, 1);
        assert_eq!(read(&root, "big/b.bin"), b"two");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_whose_bytes_do_not_match_the_manifest_is_refused() {
        let stub = Stub::start();
        stub.set_file("big/a.bin", b"good");
        stub.set_file("big/b.bin", b"two");
        stub.corrupt_file("big/a.bin", b"evil");
        let root = temp_root("corrupt");
        let err = sync(&stub.url(), &root).unwrap_err().to_string();
        assert!(err.contains("hash") || err.contains("does not match"), "{err}");
        assert!(!root.join("big/a.bin").exists(), "a bad download is not installed");
        assert!(!root.join(".sync.tsv").exists(), "the state is not recorded");
        assert_eq!(read(&root, "big/b.bin"), b"two", "the good file still arrived");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_dead_server_names_the_command_to_start() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let root = temp_root("down");
        let err = sync(&format!("http://127.0.0.1:{port}"), &root).unwrap_err().to_string();
        assert!(err.contains("dev-data"), "{err}");
        assert!(err.contains(&port.to_string()), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_parsing() {
        assert_eq!(parse_config(r#"{"url":"http://mac.local:8000/"}"#).unwrap(), "http://mac.local:8000");
        assert!(parse_config(r#"{"url":"https://mac.local:8000"}"#).is_err());
        assert!(parse_config(r#"{"nope": 1}"#).is_err());
        assert!(parse_config("not json").is_err());
    }

    #[test]
    fn endpoint_parsing() {
        let ep = Endpoint::parse("http://192.168.1.20:8000/").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("192.168.1.20", 8000));
        let ep = Endpoint::parse("http://mac.local").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("mac.local", 80));
        assert!(Endpoint::parse("https://mac.local:8000").is_err());
        assert!(Endpoint::parse("http://").is_err());
    }
}
