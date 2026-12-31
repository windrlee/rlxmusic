// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! Local cache of played audio so a second listen does not hit the network.

use lx_core::{anyhow, bail, MusicInfo, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_FILE: u64 = 300 * 1024 * 1024;
const MIN_FILE: u64 = 8 * 1024;
const RANGE_SLICE: u64 = 2 * 1024 * 1024;
const QUALITY_ORDER: [&str; 4] = ["flac24bit", "flac", "320k", "128k"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub song_id: String,
    pub quality: String,
    pub mime: String,
    pub size: u64,
    pub at: u64,
    pub stored: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub key: String,
    pub path: String,
    pub quality: String,
    pub mime: String,
    pub via: Option<String>,
}

pub struct AudioBody {
    pub status: u16,
    pub mime: String,
    pub total: u64,
    pub start: u64,
    pub end: u64,
    pub bytes: Vec<u8>,
}

pub struct AudioCache {
    dir: PathBuf,
    index: Mutex<HashMap<String, Entry>>,
    inflight: Mutex<HashSet<String>>,
}

// The desktop sweep runs every five minutes. Reads only affect LRU order.
pub(super) const RETENTION: Duration = Duration::from_secs(24 * 3600 - 300);

fn expired(stored: u64, now: u64) -> bool {
    now < stored || now - stored >= RETENTION.as_secs()
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn cache_key(song_id: &str, quality: &str) -> String {
    lx_core::util::md5_hex(format!("{song_id}|{quality}"))
}

pub fn sniff_audio(b: &[u8]) -> &'static str {
    if b.len() >= 3 && &b[..3] == b"ID3" {
        return "audio/mpeg";
    }
    if b.len() >= 2 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0 {
        return "audio/mpeg";
    }
    if b.len() >= 4 && &b[..4] == b"fLaC" {
        return "audio/flac";
    }
    if b.len() >= 4 && &b[..4] == b"OggS" {
        return "audio/ogg";
    }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        return "audio/wav";
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        return "audio/mp4";
    }
    "application/octet-stream"
}

pub fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let h = h.trim().strip_prefix("bytes=")?;
    let (a, b) = h.split_once('-')?;
    if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 || len == 0 {
            return None;
        }
        let start = len.saturating_sub(n);
        return Some((start, len - 1));
    }
    let start: u64 = a.parse().ok()?;
    let end = if b.is_empty() { len.saturating_sub(1) } else { b.parse::<u64>().ok()?.min(len.saturating_sub(1)) };
    if start > end || start >= len {
        return None;
    }
    Some((start, end))
}

fn referer_for(url: &str) -> String {
    let parsed = lx_core::reqwest::Url::parse(url).ok();
    let host = parsed.as_ref().and_then(|u| u.host_str()).unwrap_or("");
    if host.contains("qq.com") {
        return "https://y.qq.com/".into();
    }
    if host.contains("163.com") || host.contains("126.net") {
        return "https://music.163.com/".into();
    }
    if host.contains("kuwo") {
        return "https://www.kuwo.cn/".into();
    }
    if host.contains("kugou") {
        return "https://www.kugou.com/".into();
    }
    if host.contains("migu") {
        return "https://music.migu.cn/".into();
    }
    parsed.map(|u| format!("{}://{}/", u.scheme(), u.host_str().unwrap_or(""))).unwrap_or_default()
}

/// A cached file this much smaller than any legitimate track of its quality is a
/// placeholder/preview clip (some 缝合 sources answer a 320k request with a
/// fixed ~148 KB, 24 s TTS clip). It plays for half a minute and stops, which is
/// worse than a cache miss: drop it so the song goes back through `musicUrl`.
fn plausible_audio(quality: &str, size: u64) -> bool {
    // A real 128k track is ~3.5 MB for 3.5 min; FLAC is tens of MB.
    // 300 KB is below any legitimate song, above the ~148 KB clip.
    let floor = match quality {
        "flac" | "flac24bit" => 2 * 1024 * 1024,
        _ => 300 * 1024,
    };
    size >= floor
}

fn cacheable_url(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    (u.starts_with("http://") || u.starts_with("https://"))
        && !u.contains(".m3u8")
        && !u.contains("m3u8?")
        && !u.contains(".mpd")
        && !u.contains("application/vnd.apple.mpegurl")
}

fn pick_key(want: &str, have: &[(String, String)]) -> Option<String> {
    if let Some((_, k)) = have.iter().find(|(q, _)| q == want) {
        return Some(k.clone());
    }
    let rank = |q: &str| QUALITY_ORDER.iter().position(|x| *x == q).unwrap_or(99) as i32;
    let w = rank(want);
    have.iter()
        .min_by_key(|(q, _)| {
            let r = rank(q);
            ((r - w).unsigned_abs(), r)
        })
        .map(|(_, k)| k.clone())
}

/// What a probe found: a usable audio link, or a link that does answer with
/// audio bytes but is a placeholder/preview clip (never worth playing).
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Good,
    /// The link's total size in bytes.
    Placeholder(u64),
}

/// Playback consumes the validated HTTP body. URL-only callers keep the
/// small Range probe so downloads and exports do not hold open media bodies.
pub async fn probe(url: &str, expect_bytes: Option<u64>, playback: bool)
    -> Result<(Link, Option<lx_core::http::AudioStart>)> {
    if !cacheable_url(url) {
        return Ok((Link::Good, None));
    }
    let fetch = async {
        let request = lx_core::http::audio_request(url);
        let resp = if playback { request } else { request.header("Range", "bytes=0-15") }
            .send().await?;
        inspect_probe(resp, expect_bytes, playback).await
    };
    tokio::time::timeout(Duration::from_secs(8), fetch).await.map_err(|_| anyhow!("no answer in 8 s"))?
}

async fn inspect_probe(mut resp: lx_core::reqwest::Response, expect_bytes: Option<u64>, playback: bool)
    -> Result<(Link, Option<lx_core::http::AudioStart>)> {
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    // The response's own total byte count (from `Content-Range: bytes 0-15/148117`,
    // or `Content-Length` when the server ignored the Range header).
    let total = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or_else(|| resp.content_length());
    let first = resp.chunk().await?.unwrap_or_default();
    match first.first() {
        None => bail!("empty response"),
        Some(b'<' | b'{' | b'[') => bail!("not audio"),
        Some(_) => {}
    }
    if let (Some(actual), Some(want)) = (total, expect_bytes) {
        if want > 0 && actual.saturating_mul(4) < want {
            return Ok((Link::Placeholder(actual), None));
        }
    }
    let start = playback.then(|| lx_core::http::AudioStart {
        response: resp, first: first.to_vec(), length: total,
    });
    Ok((Link::Good, start))
}

/// `3.54MB` / `10146173` -> bytes. `None` when the string is not a size.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let num: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let unit: String = s.chars().skip(num.len()).collect();
    let n: f64 = num.parse().ok()?;
    let mul = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1.0,
        "K" | "KB" => 1024.0,
        "M" | "MB" => 1024.0 * 1024.0,
        "G" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * mul) as u64)
}

/// The size the song itself declared for `quality`, if any. Read from both
/// `meta._qualitys` and `meta.qualitys` (kg/wy fill `_qualitys`; older saved
/// songs only have the array).
pub fn declared_size(info: &MusicInfo, quality: &str) -> Option<u64> {
    info.meta
        ._qualitys
        .get(quality)
        .and_then(|q| q.size.as_deref())
        .or_else(|| {
            info.meta
                .qualitys
                .iter()
                .find(|q| q.ty == quality)
                .and_then(|q| q.size.as_deref())
        })
        .and_then(parse_size)
}

impl AudioCache {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let index: HashMap<String, Entry> =
            std::fs::read(dir.join("index.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let cache = Self { dir, index: Mutex::new(index), inflight: Mutex::new(HashSet::new()) };
        cache.prune(now_secs());
        Ok(cache)
    }

    pub(super) fn prune(&self, now: u64) {
        let mut map = self.index.lock().unwrap();
        let before = map.len();
        map.retain(|key, entry| {
            if key != &cache_key(&entry.song_id, &entry.quality) { return false; }
            let path = self.path(key);
            if !expired(entry.stored, now) {
                return path.symlink_metadata().is_ok_and(|m| m.is_file());
            }
            // Retry locked files on the next sweep, but never serve them.
            matches!(std::fs::remove_file(path), Err(e) if e.kind() != std::io::ErrorKind::NotFound)
        });
        if map.len() != before { self.save_index(&map); }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }

    fn save_index(&self, map: &HashMap<String, Entry>) {
        let tmp = self.dir.join(".index.json.tmp");
        if let Ok(buf) = serde_json::to_vec(map) {
            if std::fs::write(&tmp, buf).is_ok() {
                let _ = std::fs::rename(tmp, self.dir.join("index.json"));
            }
        }
    }

    pub fn lookup(&self, song_id: &str, want: &str) -> Option<Hit> {
        let mut map = self.index.lock().unwrap();
        let now = now_secs();
        let have: Vec<(String, String)> = map
            .iter()
            .filter(|(_, e)| e.song_id == song_id && !expired(e.stored, now))
            .filter(|(k, _)| self.path(k).is_file())
            .map(|(k, e)| (e.quality.clone(), k.clone()))
            .collect();
        let key = pick_key(want, &have)?;
        let path = self.path(&key);
        // A cached placeholder (the 24 s TTS clip some 缝合 sources answer a
        // 320k request with, stored before `probe` learned to reject it) is
        // worse than a cache miss: it plays for half a minute and stops. Treat
        // anything absurdly smaller than the quality's floor as a miss and drop
        // it, so the song goes back through `musicUrl` and gets a real link.
        let entry_size = map.get(&key).map(|e| e.size).unwrap_or(0);
        let entry_quality = map.get(&key).map(|e| e.quality.clone()).unwrap_or_default();
        if !file_is_audio(&path) || !plausible_audio(&entry_quality, entry_size) {
            map.remove(&key);
            let _ = std::fs::remove_file(&path);
            self.save_index(&map);
            return None;
        }
        let hit = {
            let e = map.get_mut(&key)?;
            e.at = now_secs();
            Hit {
                key: key.clone(),
                path: path.to_string_lossy().into_owned(),
                quality: e.quality.clone(),
                mime: e.mime.clone(),
                via: e.via.clone(),
            }
        };
        self.save_index(&map);
        Some(hit)
    }

    pub fn info(&self) -> (u64, u32) {
        let map = self.index.lock().unwrap();
        let bytes: u64 = map.values().map(|e| e.size).sum();
        (bytes, map.len() as u32)
    }

    pub fn drop_key(&self, key: &str) {
        let mut map = self.index.lock().unwrap();
        if map.remove(key).is_none() { return; }
        let _ = std::fs::remove_file(self.path(key));
        self.save_index(&map);
    }

    pub fn clear(&self) {
        let mut map = self.index.lock().unwrap();
        for key in map.keys() {
            let _ = std::fs::remove_file(self.path(key));
        }
        map.clear();
        self.save_index(&map);
    }

    fn evict(&self, map: &mut HashMap<String, Entry>, extra: u64) {
        let mut total: u64 = map.values().map(|e| e.size).sum::<u64>().saturating_add(extra);
        if total <= MAX_BYTES {
            return;
        }
        let mut order: Vec<(u64, String, u64)> = map.iter().map(|(k, e)| (e.at, k.clone(), e.size)).collect();
        order.sort_by_key(|x| x.0);
        for (_, k, size) in order {
            if total <= MAX_BYTES * 9 / 10 {
                break;
            }
            map.remove(&k);
            let _ = std::fs::remove_file(self.path(&k));
            total = total.saturating_sub(size);
        }
    }

    /// Downloads `url` into the cache. No-op if the song is already stored or the URL is a stream.
    pub async fn save(&self, song_id: &str, quality: &str, url: &str, via: Option<String>) -> Result<()> {
        if !cacheable_url(url) {
            return Ok(());
        }
        let key = cache_key(song_id, quality);
        let path = self.path(&key);
        self.prune(now_secs());
        if path.is_file() && self.index.lock().unwrap().contains_key(&key) {
            if file_is_audio(&path) {
                return Ok(());
            }
            self.drop_key(&key);
        }
        {
            let mut inf = self.inflight.lock().unwrap();
            if !inf.insert(key.clone()) {
                return Ok(());
            }
        }
        let result = self.download(&key, song_id, quality, url, via).await;
        self.inflight.lock().unwrap().remove(&key);
        result
    }

    async fn download(&self, key: &str, song_id: &str, quality: &str, url: &str, via: Option<String>) -> Result<()> {
        let tmp = self.path(key).with_extension("part");
        let referer = referer_for(url);
        let origin = referer.trim_end_matches('/');
        let mut resp = lx_core::http::audio_request(url)
            .header("User-Agent", lx_core::http::UA_DESKTOP)
            .header("Accept", "*/*")
            .header("Referer", &referer)
            .header("Origin", origin)
            .timeout(Duration::from_secs(300))
            .send()
            .await?;
        if matches!(resp.status().as_u16(), 401 | 403) {
            resp = lx_core::http::audio_request(url)
                .header("User-Agent", lx_core::http::UA_DESKTOP)
                .header("Accept", "*/*")
                .timeout(Duration::from_secs(300))
                .send()
                .await?;
        }
        if !resp.status().is_success() {
            bail!("audio GET failed: {}", resp.status());
        }
        let header_ct = resp.headers().get(lx_core::reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        if resp.content_length().is_some_and(|n| n > MAX_FILE) {
            bail!("audio too large");
        }
        // Stream to disk: a FLAC can be tens of MB, and this runs beside playback.
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut total: u64 = 0;
        let mut mime = "";
        let written: Result<()> = async {
            while let Some(chunk) = resp.chunk().await? {
                if total == 0 {
                    if matches!(chunk.first(), Some(b'<' | b'{')) {
                        bail!("audio response is not audio");
                    }
                    mime = sniff_audio(&chunk);
                    if mime == "application/octet-stream" {
                        if header_ct.starts_with("video/mp4") {
                            mime = "audio/mp4";
                        } else if header_ct.starts_with("audio/") {
                            mime = "audio/mpeg";
                        } else {
                            bail!("unrecognised audio");
                        }
                    }
                }
                total += chunk.len() as u64;
                if total > MAX_FILE {
                    bail!("audio too large");
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
            if total < MIN_FILE {
                bail!("audio too small");
            }
            // Refuse to store a placeholder clip: it would then shadow the real
            // link on every later play of this song, and `lookup` would hand it
            // back as a cache hit.
            if !plausible_audio(quality, total) {
                bail!("audio too small for quality {quality}: {total} bytes");
            }
            Ok(())
        }
        .await;
        drop(file);
        if let Err(e) = written {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        let dest = self.path(key);
        tokio::fs::rename(&tmp, &dest).await?;
        let entry = Entry { song_id: song_id.into(), quality: quality.into(), mime: mime.into(), size: total, at: now_secs(), stored: now_secs(), via };
        let mut map = self.index.lock().unwrap();
        self.evict(&mut map, total);
        map.insert(key.to_string(), entry);
        self.save_index(&map);
        Ok(())
    }

    pub async fn serve(&self, key: &str, range: Option<&str>, head: bool) -> Result<AudioBody> {
        let mime = {
            let mut map = self.index.lock().unwrap();
            let e = map.get_mut(key).ok_or_else(|| anyhow!("not cached"))?;
            if expired(e.stored, now_secs()) { bail!("expired cache entry"); }
            e.at = now_secs();
            e.mime.clone()
        };
        serve_file(&self.path(key), mime, range, head).await
    }
}

/// Answers a (Range) request for `path`.
pub async fn serve_file(path: &Path, mime: String, range: Option<&str>, head: bool) -> Result<AudioBody> {
    let total = tokio::fs::metadata(path).await?.len().max(1);
    let (start, end) = match range.and_then(|h| parse_range(h, total)) {
        // The player asks for `bytes=0-` and reads on; answering in slices keeps
        // a whole FLAC from being read into memory per request.
        Some((a, b)) => (a, b.min(a + RANGE_SLICE - 1)),
        None => (0, total - 1),
    };
    let status = if range.is_some() { 206 } else { 200 };
    let bytes = if head { Vec::new() } else { read_slice(path, start, end).await? };
    Ok(AudioBody { status, mime, total, start, end, bytes })
}

fn file_is_audio(path: &Path) -> bool {
    let mut buf = [0u8; 16];
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let n = std::io::Read::read(&mut f, &mut buf).unwrap_or(0);
    n > 0 && sniff_audio(&buf[..n]) != "application/octet-stream"
}

async fn read_slice(path: &Path, start: u64, end: u64) -> Result<Vec<u8>> {
    let mut f = tokio::fs::File::open(path).await?;
    f.seek(std::io::SeekFrom::Start(start)).await?;
    let n = (end - start + 1) as usize;
    let mut buf = vec![0u8; n];
    f.read_exact(&mut buf).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_age_is_independent_of_access_and_scoped_to_index() {
        let dir = std::env::temp_dir().join(format!("cache-test-{}-{}", std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        let cache = AudioCache::new(dir.clone()).unwrap();
        let key = cache_key("fixture", "128k");
        std::fs::write(cache.path(&key), b"fixture").unwrap();
        std::fs::write(dir.join("unrelated"), b"keep").unwrap();
        let deadline = 10 + RETENTION.as_secs();
        cache.index.lock().unwrap().insert(key.clone(), Entry {
            song_id: "fixture".into(), quality: "128k".into(), mime: String::new(),
            size: 7, at: deadline - 1, stored: 10, via: None,
        });
        cache.prune(deadline - 1);
        assert!(cache.path(&key).is_file());
        cache.prune(deadline);
        assert!(!cache.path(&key).exists());
        cache.drop_key("unrelated");
        cache.clear();
        assert_eq!(std::fs::read(dir.join("unrelated")).unwrap(), b"keep");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn probe_responses_without_network() {
        let response = || lx_core::reqwest::Response::from(
            http::Response::builder().header("content-range", "bytes 0-3/8")
                .body(b"ID3!".to_vec()).unwrap()
        );
        let (link, start) = inspect_probe(response(), Some(8), true).await.unwrap();
        assert_eq!(link, Link::Good);
        let start = start.unwrap();
        assert_eq!(start.first, b"ID3!");
        assert_eq!(start.length, Some(8));
        assert_eq!(inspect_probe(response(), Some(1024), true).await.unwrap().0, Link::Placeholder(8));
        assert!(inspect_probe(response(), None, false).await.unwrap().1.is_none());
        let bad = lx_core::reqwest::Response::from(http::Response::new(b"<html>".to_vec()));
        assert!(inspect_probe(bad, None, true).await.is_err());
    }

    #[tokio::test]
    async fn playback_reuses_first_chunk_and_preserves_probe_checks() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", listener.local_addr().unwrap());
        let (release, ready) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for i in 0..3 {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let headers = BufReader::new(&conn).lines().map(|line| line.unwrap())
                    .take_while(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
                assert_eq!(headers.to_lowercase().contains("range: bytes=0-15"), i == 2);
                write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nID3!").unwrap();
                if i == 0 {
                    // The body cannot finish until the probe has returned.
                    ready.recv_timeout(Duration::from_secs(5)).unwrap();
                    conn.write_all(b"tail").unwrap();
                }
            }
        });
        let (link, start) = probe(&url, Some(8), true).await.unwrap();
        assert_eq!(link, Link::Good);
        let mut start = start.unwrap();
        assert_eq!(start.length, Some(8));
        release.send(()).unwrap();
        while let Some(chunk) = start.response.chunk().await.unwrap() {
            start.first.extend_from_slice(&chunk);
        }
        assert_eq!(start.first, b"ID3!tail");
        let (link, body) = probe(&url, Some(1024), true).await.unwrap();
        assert_eq!(link, Link::Placeholder(8));
        assert!(body.is_none());
        assert!(probe(&url, None, false).await.unwrap().1.is_none());
        server.join().unwrap();
    }

    #[test]
    fn sniffs() {
        assert_eq!(sniff_audio(b"ID3\x04"), "audio/mpeg");
        assert_eq!(sniff_audio(&[0xFF, 0xFB, 0, 0]), "audio/mpeg");
        assert_eq!(sniff_audio(b"fLaC...."), "audio/flac");
        let mut m4a = vec![0u8; 12];
        m4a[4..8].copy_from_slice(b"ftyp");
        assert_eq!(sniff_audio(&m4a), "audio/mp4");
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-10", 1000), Some((990, 999)));
        assert_eq!(parse_range("bytes=5-1", 1000), None);
    }

    #[test]
    fn picks_exact_then_nearest() {
        let have = vec![("128k".into(), "a".into()), ("flac".into(), "b".into())];
        assert_eq!(pick_key("128k", &have).as_deref(), Some("a"));
        assert_eq!(pick_key("320k", &have).as_deref(), Some("b"));
    }

    #[test]
    fn rejects_placeholder_clip_sizes() {
        // The fixed 24 s TTS clip the 缝合 sources answer a 320k request with.
        assert!(!plausible_audio("320k", 148_117));
        assert!(!plausible_audio("128k", 148_117));
        assert!(!plausible_audio("flac", 148_117));
        // A real track of any quality passes.
        assert!(plausible_audio("128k", 3_711_103));
        assert!(plausible_audio("320k", 8_836_000));
        assert!(plausible_audio("flac", 25_000_000));
    }

    #[test]
    fn parses_declared_sizes() {
        assert_eq!(parse_size("3.54MB"), Some(3_711_959));
        assert_eq!(parse_size("320KB"), Some(327_680));
        assert_eq!(parse_size("10146173"), Some(10_146_173));
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("n/a"), None);
    }

    #[test]
    fn reads_declared_size_from_both_shapes() {
        // kg/wy fill `_qualitys`; older saved songs only have the array.
        let mut s = MusicInfo::online("kg", "1", "A", "B");
        s.push_quality("320k", Some("10.37MB".into()), None);
        assert_eq!(declared_size(&s, "320k"), Some(10_873_733));
        // A song with only the array (no `_qualitys`) still resolves.
        let v: MusicInfo = serde_json::from_value(serde_json::json!({
            "id": "wy_1", "name": "A", "singer": "B", "source": "wy",
            "meta": { "songId": "1", "qualitys": [{"type": "128k", "size": "3.54MB"}] }
        }))
        .unwrap();
        assert_eq!(declared_size(&v, "128k"), Some(3_711_959));
        assert_eq!(declared_size(&v, "flac"), None);
    }
}
