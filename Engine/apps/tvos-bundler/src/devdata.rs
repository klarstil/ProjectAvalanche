//! The dev-data server: serves the staged `Stage/GameData` tree to the Apple TV (and the Simulator) over the local
//! network for the fast device loop, beside a manifest of every file's size and BLAKE3.
//!
//! Endpoints:
//! - `GET /manifest` — `ssx_content::devdata::DevManifest` text (`# pj-devdata 1 <generation>` then
//!   `path\tsize\tblake3` rows). Rebuilt on each request from a stat walk; files whose size and mtime match the cache
//!   (`<stage>/.devdata-cache.tsv`) keep their recorded hash, so a cold start hashes the tree once and later requests
//!   only hash changed files.
//! - `GET /file/<percent-encoded path>` — the file's bytes, streamed, with `Content-Length`.
//!
//! Plain HTTP/1.1 with keep-alive on `std::net`: the server is a Mac-side development tool for the trusted LAN.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use ssx_content::devdata::{self, DevManifest, Entry};
use ssx_content::hash::{ContentHash, hash_file};

use crate::bundle::PlanContext;
use crate::util;

const CACHE_FILE: &str = ".devdata-cache.tsv";
const CACHE_HEADER: &str = "# pj-devdata-cache 1";
const IO_TIMEOUT: Duration = Duration::from_secs(120);

/// `dev-data`: the server process (runs until interrupted).
pub struct DevData {
    pub stage: PathBuf,
    /// Bind address: `0.0.0.0` listens on the LAN; `127.0.0.1` only local.
    pub host: String,
    pub port: u16,
}

impl DevData {
    pub fn run(&self, _cx: &mut PlanContext) -> Result<()> {
        let game = self.stage.join("GameData");
        if !game.is_dir() {
            bail!("{} is missing: run `tvos-bundler stage` first (or point --stage at one)", game.display());
        }
        let listener = TcpListener::bind((self.host.as_str(), self.port))
            .with_context(|| format!("listening on {}:{}", self.host, self.port))?;
        let port = listener.local_addr().context("reading the server address")?.port();
        let urls = advertised_urls(port);
        println!("serving {} over the local network", game.display());
        for url in &urls {
            println!("  {url}");
        }
        println!(
            "start the app with `tvos-bundler dev --dev-data {}` (or use the URL in a dev build's devdata.json)",
            urls[0]
        );
        println!(
            "the manifest is hashed once on the first request (the cache is {}), then only changed files",
            self.stage.join(CACHE_FILE).display()
        );
        println!("Ctrl-C stops the server");
        let state = Arc::new(ServerState::new(game, self.stage.join(CACHE_FILE)));
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let state = Arc::clone(&state);
            std::thread::spawn(move || serve_connection(&state, stream));
        }
        Ok(())
    }
}

/// The URLs an Apple TV on this Mac's network can try: the mDNS name first (it follows DHCP changes), then the
/// IPv4 addresses of the usual Ethernet/Wi-Fi interfaces.
pub fn advertised_urls(port: u16) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(name) = local_hostname() {
        out.push(format!("http://{name}.local:{port}"));
    }
    for ip in ipv4_addresses() {
        let url = format!("http://{ip}:{port}");
        if !out.contains(&url) {
            out.push(url);
        }
    }
    if out.is_empty() {
        out.push(format!("http://localhost:{port}"));
    }
    out
}

/// The URL `dev` writes into `devdata.json` when `--dev-data` is not given: the mDNS name (or the first interface
/// address).
pub fn default_url(port: u16) -> String {
    advertised_urls(port).into_iter().next().expect("advertised_urls always has one")
}

fn local_hostname() -> Option<String> {
    let out = std::process::Command::new("scutil").args(["--get", "LocalHostName"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty() && !name.chars().any(char::is_whitespace)).then_some(name)
}

fn ipv4_addresses() -> Vec<String> {
    ["en0", "en1", "en2"]
        .iter()
        .filter_map(|interface| {
            let out = std::process::Command::new("ipconfig").args(["getifaddr", interface]).output().ok()?;
            let ip = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (out.status.success() && !ip.is_empty()).then_some(ip)
        })
        .collect()
}

/// The manifest cache: path → (size, mtime in nanoseconds, BLAKE3).
type Cache = HashMap<String, (u64, u128, ContentHash)>;

struct ServerState {
    game: PathBuf,
    cache_path: PathBuf,
    cache: Mutex<Cache>,
    loaded: Mutex<bool>,
}

impl ServerState {
    fn new(game: PathBuf, cache_path: PathBuf) -> Self {
        Self { game, cache_path, cache: Mutex::new(Cache::new()), loaded: Mutex::new(false) }
    }

    /// The manifest text for the current tree: a stat walk, rehashing only files the cache does not know.
    fn manifest_text(&self) -> Result<String> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if !*loaded {
            if let Some(disk) = load_cache(&self.cache_path) {
                *cache = disk;
            }
            *loaded = true;
        }
        let (manifest, rehashed, hashed_bytes) = build_manifest(&self.game, &mut cache)?;
        drop(loaded);
        if rehashed > 0 {
            println!(
                "devdata: hashed {} changed file(s) ({})",
                util::count(rehashed as u64),
                util::bytes(hashed_bytes)
            );
            if let Err(e) = save_cache(&self.cache_path, &cache) {
                println!("note: the manifest cache was not saved ({e})");
            }
        }
        Ok(manifest.to_text())
    }
}

/// Builds the manifest from a walk of `game`, reusing the cached hash of every file whose size and mtime match.
/// Returns the manifest, how many files were hashed and their total bytes.
fn build_manifest(game: &Path, cache: &mut Cache) -> Result<(DevManifest, usize, u64)> {
    let mut files = Vec::new();
    walk_files(game, Path::new(""), &mut files)?;
    let mut next = Cache::new();
    let mut entries = BTreeMap::new();
    let mut rehashed = 0usize;
    let mut rehashed_bytes = 0u64;
    for (rel, path) in files {
        let meta = fs::metadata(&path).with_context(|| format!("reading {}", path.display()))?;
        let size = meta.len();
        let mtime = mtime_ns(&meta);
        let hash = match cache.get(&rel) {
            Some((cached_size, cached_mtime, hash)) if *cached_size == size && *cached_mtime == mtime => *hash,
            _ => {
                let (hashed_size, hash) = hash_file(&path).with_context(|| format!("hashing {}", path.display()))?;
                if hashed_size != size {
                    bail!("{} changed while hashing ({size} to {hashed_size} bytes)", path.display());
                }
                rehashed += 1;
                rehashed_bytes += size;
                hash
            }
        };
        next.insert(rel.clone(), (size, mtime, hash));
        entries.insert(rel, Entry { size, hash });
    }
    *cache = next;
    Ok((DevManifest::from_entries(entries), rehashed, rehashed_bytes))
}

fn walk_files(dir: &Path, rel: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<io::Result<Vec<_>>>()
        .with_context(|| format!("reading {}", dir.display()))?;
    names.sort_by_key(|entry| entry.file_name());
    for entry in names {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        let path = dir.join(&name);
        let meta = entry.metadata().with_context(|| format!("reading {}", path.display()))?;
        if meta.is_dir() {
            walk_files(&path, &child_rel, out)?;
        } else if meta.is_file() {
            let rel = child_rel.to_string_lossy().replace('\\', "/");
            devdata::check_path(&rel).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            out.push((rel, path));
        }
    }
    Ok(())
}

fn mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

fn load_cache(path: &Path) -> Option<Cache> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()? != CACHE_HEADER {
        return None;
    }
    let mut cache = Cache::new();
    for line in lines {
        let cols: Vec<&str> = line.split('\t').collect();
        let [rel, size, mtime, hash] = cols[..] else { continue };
        let (Ok(size), Ok(mtime), Ok(hash)) = (size.parse::<u64>(), mtime.parse::<u128>(), hash.parse::<ContentHash>())
        else {
            continue;
        };
        if devdata::check_path(rel).is_err() {
            continue;
        }
        cache.insert(rel.to_string(), (size, mtime, hash));
    }
    Some(cache)
}

fn save_cache(path: &Path, cache: &Cache) -> Result<()> {
    let mut text = String::from(CACHE_HEADER);
    text.push('\n');
    for (rel, (size, mtime, hash)) in cache {
        text.push_str(&format!("{rel}\t{size}\t{mtime}\t{hash}\n"));
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn serve_connection(state: &ServerState, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    loop {
        let mut request_line = String::new();
        match reader.read_line(&mut request_line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let request_line = request_line.trim_end_matches(['\r', '\n']).to_string();
        if request_line.is_empty() {
            continue;
        }
        let mut connection_close = false;
        let mut header_line = String::new();
        loop {
            header_line.clear();
            match reader.read_line(&mut header_line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let header = header_line.trim_end_matches(['\r', '\n']);
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.trim().eq_ignore_ascii_case("connection")
            {
                connection_close |= value.trim().eq_ignore_ascii_case("close");
            }
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("");
        let version = parts.next().unwrap_or("HTTP/1.1");
        if version != "HTTP/1.1" {
            connection_close = true;
        }
        let served = match method {
            "GET" if target == "/manifest" => match state.manifest_text() {
                Ok(text) => {
                    write_bytes(&mut writer, "200 OK", "text/plain; charset=utf-8", text.as_bytes(), connection_close)
                }
                Err(e) => {
                    println!("devdata: manifest failed: {e:#}");
                    write_bytes(
                        &mut writer,
                        "500 Internal Server Error",
                        "text/plain; charset=utf-8",
                        "manifest failed\n".as_bytes(),
                        true,
                    )
                }
            },
            "GET" => match target.strip_prefix("/file/") {
                Some(encoded) => serve_file(state, &mut writer, encoded, connection_close),
                None if target == "/" => write_bytes(
                    &mut writer,
                    "200 OK",
                    "text/plain; charset=utf-8",
                    b"tvos-bundler dev-data: GET /manifest, GET /file/<path>\n",
                    connection_close,
                ),
                None => write_bytes(
                    &mut writer,
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    b"not found\n",
                    connection_close,
                ),
            },
            _ => write_bytes(
                &mut writer,
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                b"GET only\n",
                connection_close,
            ),
        };
        if served.is_err() || connection_close {
            break;
        }
    }
}

fn serve_file(state: &ServerState, writer: &mut TcpStream, encoded: &str, connection_close: bool) -> io::Result<()> {
    let rel = match devdata::decode_path(encoded) {
        Ok(rel) => rel,
        Err(e) => {
            return write_bytes(
                writer,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                format!("{e}\n").as_bytes(),
                connection_close,
            );
        }
    };
    if let Err(e) = devdata::check_path(&rel) {
        return write_bytes(
            writer,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            format!("{e}\n").as_bytes(),
            connection_close,
        );
    }
    let path = state.game.join(&rel);
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(_) => {
            return write_bytes(writer, "404 Not Found", "text/plain; charset=utf-8", b"not found\n", connection_close);
        }
    };
    let len = match file.metadata() {
        Ok(meta) => meta.len(),
        Err(_) => {
            return write_bytes(writer, "404 Not Found", "text/plain; charset=utf-8", b"not found\n", connection_close);
        }
    };
    let connection = if connection_close { "close" } else { "keep-alive" };
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: {connection}\r\n\r\n"
    );
    writer.write_all(header.as_bytes())?;
    let mut limited = file.take(len);
    io::copy(&mut limited, writer)?;
    writer.flush()
}

fn write_bytes(
    writer: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    connection_close: bool,
) -> io::Result<()> {
    let connection = if connection_close { "close" } else { "keep-alive" };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n",
        body.len()
    );
    writer.write_all(header.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[(&str, &[u8])]) {
        for (rel, bytes) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tvos-bundler-devdata-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn manifest_lists_every_file_with_its_hash_and_reuses_the_cache() {
        let root = temp("manifest");
        let game = root.join("GameData");
        tree(&game, &[("big/a.bin", b"one"), ("disc/movie.vp6", b"two"), ("dlc/title updates/x.dat", b"three")]);
        let mut cache = Cache::new();
        let (manifest, rehashed, bytes) = build_manifest(&game, &mut cache).unwrap();
        assert_eq!(rehashed, 3);
        assert_eq!(bytes, 3 + 3 + 5);
        assert_eq!(manifest.entries.len(), 3);
        assert_eq!(manifest.entries["big/a.bin"].hash, ContentHash::of(b"one"));
        assert_eq!(manifest.entries["dlc/title updates/x.dat"].size, 5);
        let text = manifest.to_text();
        assert_eq!(DevManifest::parse(&text).unwrap(), manifest);

        // Unchanged: no file is hashed again, and the generation is the same.
        let (again, rehashed, _) = build_manifest(&game, &mut cache).unwrap();
        assert_eq!(rehashed, 0);
        assert_eq!(again.generation, manifest.generation);

        // One changed file: only it is rehashed and the generation changes.
        fs::write(game.join("disc/movie.vp6"), b"two changed").unwrap();
        let (changed, rehashed, bytes) = build_manifest(&game, &mut cache).unwrap();
        assert_eq!(rehashed, 1);
        assert_eq!(bytes, 11);
        assert_ne!(changed.generation, manifest.generation);
        assert_eq!(changed.entries["big/a.bin"].hash, ContentHash::of(b"one"));
        assert_eq!(changed.entries["disc/movie.vp6"].hash, ContentHash::of(b"two changed"));

        // A new file and a removed file.
        fs::write(game.join("big/new.bin"), b"new").unwrap();
        fs::remove_file(game.join("big/a.bin")).unwrap();
        let (edited, rehashed, _) = build_manifest(&game, &mut cache).unwrap();
        assert_eq!(rehashed, 1);
        assert!(!edited.entries.contains_key("big/a.bin"));
        assert_eq!(edited.entries["big/new.bin"].hash, ContentHash::of(b"new"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_cache_file_round_trips_and_tolerates_damage() {
        let root = temp("cache");
        let cache_path = root.join(CACHE_FILE);
        let mut cache = Cache::new();
        cache.insert("big/a.bin".into(), (3, 12345, ContentHash::of(b"one")));
        save_cache(&cache_path, &cache).unwrap();
        assert_eq!(load_cache(&cache_path).unwrap(), cache);

        fs::write(&cache_path, "# pj-devdata-cache 1\nbad line\n../x\t1\t2\t3\n").unwrap();
        assert_eq!(load_cache(&cache_path).unwrap(), Cache::new());
        fs::write(&cache_path, "not the header\n").unwrap();
        assert!(load_cache(&cache_path).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn advertised_urls_prefer_the_mdns_name() {
        let urls = advertised_urls(8000);
        assert!(!urls.is_empty());
        assert!(urls.iter().all(|u| u.starts_with("http://") && u.ends_with(":8000")), "{urls:?}");
        assert_eq!(default_url(8000), urls[0]);
    }
}
