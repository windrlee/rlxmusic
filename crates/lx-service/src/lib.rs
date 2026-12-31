// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! One `call(cmd, args)` entry point used by both the app and the dev bridge.

mod aggregate;
mod audiocache;
mod comments;
mod cover;
#[cfg(feature = "bili-metadata")]
mod bili;
mod download;
mod local;
mod store;
mod userapi;

use audiocache::AudioCache;
use lx_core::{anyhow, bail, MusicInfo, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use audiocache::{parse_size, AudioBody};
pub use aggregate::AggregatedSearch;
pub use download::{Downloads, Task as DownloadTask};
pub use store::Store;
pub use userapi::UserApis;

pub const SOURCES: [&str; 5] = ["kw", "kg", "tx", "wy", "mg"];
/// Per quality on the preferred source (unchanged from the single-source days;
/// some scripts take ~15 s to answer for TX).
const PRIMARY_TIMEOUT: Duration = Duration::from_secs(30);
/// For each other source, all qualities and the link check together.
const FALLBACK_BUDGET: Duration = Duration::from_secs(20);

type ResolvedAudio = (Value, Option<lx_core::http::AudioStart>);

struct Pick {
    start: Option<lx_core::http::AudioStart>,
    url: String,
    quality: String,
    /// The link answered with audio bytes (or was not checked).
    checked: bool,
}

// One short-lived successful page, never persisted or used by network tests.
struct SearchPage {
    keyword: String,
    page: u32,
    limit: u32,
    at: std::time::Instant,
    result: Value,
}

impl SearchPage {
    fn get(&self, keyword: &str, page: u32, limit: u32) -> Option<Value> {
        (self.keyword == keyword && self.page == page && self.limit == limit
            && self.at.elapsed() < Duration::from_secs(30)).then(|| self.result.clone())
    }
}

pub struct Service {
    tx_page: Arc<Mutex<Option<SearchPage>>>,
    pub data_dir: PathBuf,
    pub store: Store,
    pub userapis: UserApis,
    audio: Arc<AudioCache>,
    local: local::LocalLib,
    #[cfg(feature = "bili-metadata")]
    bili: bili::BiliDl,
    downloads: Arc<Downloads>,
    /// Loopback HTTP port for `<audio>` on WKWebView (custom schemes are MEDIA_ERR_SRC_NOT_SUPPORTED).
    audio_port: Mutex<Option<u16>>,
    lyric_cache: Mutex<HashMap<(String, String), (std::time::Instant, lx_core::LyricInfo)>>,
    /// 评论缓存（上限 32 首；键 `{songId}|{limit}`）。
    comment_cache: Mutex<HashMap<String, (std::time::Instant, lx_core::CommentResult)>>,
}

/// Awaits the same async function on whichever platform crate `$src` names.
macro_rules! on_source {
    ($src:expr, $f:ident ( $($arg:expr),* )) => {
        match $src {
            "kw" => lx_kw::$f($($arg),*).await,
            "kg" => lx_kg::$f($($arg),*).await,
            "tx" => lx_tx::$f($($arg),*).await,
            "wy" => lx_wy::$f($($arg),*).await,
            "mg" => lx_mg::$f($($arg),*).await,
            other => bail!("unknown source: {other}"),
        }
    };
}

/// Same for the plain (non-async) functions.
macro_rules! on_source_sync {
    ($src:expr, $f:ident ( $($arg:expr),* )) => {
        match $src {
            "kw" => lx_kw::$f($($arg),*),
            "kg" => lx_kg::$f($($arg),*),
            "tx" => lx_tx::$f($($arg),*),
            "wy" => lx_wy::$f($($arg),*),
            "mg" => lx_mg::$f($($arg),*),
            other => bail!("unknown source: {other}"),
        }
    };
}

fn arg<T: for<'de> Deserialize<'de>>(args: &Value, key: &str) -> Result<T> {
    let v = args.get(key).cloned().unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| anyhow!("argument `{key}`: {e}"))
}

fn arg_or<T: for<'de> Deserialize<'de>>(args: &Value, key: &str, default: T) -> T {
    args.get(key).cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or(default)
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

impl Service {
    pub fn start_cache_maintenance(self: &Arc<Self>, rt: &tokio::runtime::Handle) {
        let weak = Arc::downgrade(self);
        rt.spawn(async move {
            loop {
                let Some(svc) = weak.upgrade() else { break };
                if tokio::task::spawn_blocking(move || {
                    cover::prune(&svc.data_dir);
                    svc.audio.prune(audiocache::now_secs());
                    svc.lyric_cache.lock().unwrap().retain(|_, (t, _)| t.elapsed() < audiocache::RETENTION);
                    svc.comment_cache.lock().unwrap().retain(|_, (t, _)| t.elapsed() < audiocache::RETENTION);
                }).await.is_err() { break; }
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
        });
    }

    pub fn downloads(&self) -> &Downloads {
        &self.downloads
    }

    pub fn new(data_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&data_dir)?;
        let store = Store::new(data_dir.join("store"))?;
        Ok(Self {
            tx_page: Arc::default(),
            local: local::LocalLib::new(&store),
            #[cfg(feature = "bili-metadata")]
            bili: bili::BiliDl::new(),
            downloads: Arc::new(Downloads::new(&store)),
            store,
            userapis: UserApis::new(data_dir.join("userapi"))?,
            audio: Arc::new(AudioCache::new(data_dir.join("cache").join("candidate-audio-v1"))?),
            audio_port: Mutex::new(None),
            data_dir,
            lyric_cache: Mutex::new(HashMap::new()),
            comment_cache: Mutex::new(HashMap::new()),
        })
    }

    /// Starts the preferred custom source, then warms the rest as a fallback pool.
    pub async fn restore(&self) {
        self.userapis.restore().await;
    }

    /// Serve cached audio on `127.0.0.1:<ephemeral>` so WKWebView's AVPlayer can play it.
    pub fn start_audio_loopback(self: &Arc<Self>) -> Result<u16> {
        if let Some(p) = *self.audio_port.lock().unwrap() {
            return Ok(p);
        }
        let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow!("audio http bind: {e}"))?;
        let port = server
            .server_addr()
            .to_ip()
            .map(|a| a.port())
            .ok_or_else(|| anyhow!("audio http: expected a TCP address"))?;
        *self.audio_port.lock().unwrap() = Some(port);
        let svc = Arc::clone(self);
        std::thread::Builder::new()
            .name("lx-audio-http".into())
            .spawn(move || audio_loopback_thread(svc, server))
            .map_err(|e| anyhow!("audio http thread: {e}"))?;
        Ok(port)
    }

    pub async fn call(&self, cmd: &str, args: Value) -> Result<Value> {
        let src = || arg::<String>(&args, "source");
        match cmd {
            "sources" => Ok(json!(SOURCES)),
            "search" => {
                let s = src()?;
                let kw: String = arg(&args, "keyword")?;
                let page = arg_or(&args, "page", 1u32).max(1);
                let limit = arg_or(&args, "limit", 30u32).clamp(1, 100);
                if s == "tx" {
                    if let Some(hit) = self.tx_page.lock().unwrap().as_ref().and_then(|p| p.get(&kw,page,limit)) {
                        return Ok(hit);
                    }
                }
                let result = to_json(on_source!(s.as_str(), search(&kw, page, limit))?)?;
                if s == "tx" && result["list"].as_array().is_some_and(|v| !v.is_empty()) {
                    let at = std::time::Instant::now();
                    *self.tx_page.lock().unwrap() = Some(SearchPage { keyword: kw, page, limit, at, result: result.clone() });
                    let weak = Arc::downgrade(&self.tx_page);
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        if let Some(cache) = weak.upgrade() {
                            let mut slot = cache.lock().unwrap();
                            if slot.as_ref().is_some_and(|p| p.at == at) { *slot = None; }
                        }
                    });
                }
                Ok(result)
            }
            "tipSearch" => {
                let s = src()?;
                let kw: String = arg(&args, "keyword")?;
                to_json(on_source!(s.as_str(), tip_search(&kw))?)
            }
            // 以下三条是五平台并发 + 合并（上游 `aggregate.ts` 的 *All 系列）。
            "searchAll" => {
                let kw: String = arg(&args, "keyword")?;
                let page = arg_or(&args, "page", 1u32);
                let limit = arg_or(&args, "limit", 30u32);
                to_json(self.search_all(&kw, page, limit).await?)
            }
            "tipSearchAll" => {
                let kw: String = arg(&args, "keyword")?;
                to_json(self.tip_search_all(&kw).await?)
            }
            "hotSearchAll" => to_json(self.hot_search_all().await?),
            "platformHealth" => to_json(self.health()),
            "notePlayable" => {
                let s: String = arg(&args, "source")?;
                let ok: bool = arg_or(&args, "ok", true);
                self.note_playable(&s, ok);
                Ok(json!(null))
            }
            "hotSearch" => {
                let s = src()?;
                to_json(on_source!(s.as_str(), hot_search())?)
            }
            "lyric" => {
                let info: MusicInfo = arg(&args, "info")?;
                if info.source == "local" {
                    let path = self.local.allowed(&info.meta.song_id)?;
                    return to_json(local::lyric(&path));
                }
                let key = (info.source.clone(), info.id.clone());
                if let Some((_, l)) = self.lyric_cache.lock().unwrap().get(&key).filter(|(t, _)| t.elapsed() < audiocache::RETENTION) {
                    return to_json(l);
                }
                let l = on_source!(info.source.as_str(), lyric(&info))?;
                let mut c = self.lyric_cache.lock().unwrap();
                // 缓存上限调小到 64 首：一首带逐字 + 翻译的歌词 JSON 常有 20~80KB，
                // 300 首能占 10~20MB 常驻内存（而且只在内存里、重启就没了，不值得）。
                // 超过就按插入顺序淘汰最老的（不是整表清空，避免连续切歌反复重取）。
                while c.len() >= 64 {
                    let Some(k) = c.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else { break };
                    c.remove(&k);
                }
                c.insert(key, (std::time::Instant::now(), l.clone()));
                to_json(l)
            }
            "comment" => {
                let info: MusicInfo = arg(&args, "info")?;
                let limit = arg_or(&args, "limit", 20u32).clamp(1, 50);
                // 翻页偏移：热评/最新各自的已加载条数（0 = 第一页）。
                let offset = arg_or(&args, "offset", 0u32);
                if info.source == "local" {
                    bail!("本地音乐没有评论");
                }
                // 缓存：同一首歌的评论反复切页/切歌会重复拉（上游也缓存）。
                // key 带 offset，不然翻页会命中第一页的缓存。
                let key = format!("{}|{}|{limit}|{offset}", info.source, info.id);
                if let Some((_, c)) = self.comment_cache.lock().unwrap().get(&key).filter(|(t, _)| t.elapsed() < audiocache::RETENTION) {
                    return to_json(c);
                }
                let c = on_source!(info.source.as_str(), comments_page(&info, limit, offset))?;
                let mut cc = self.comment_cache.lock().unwrap();
                while cc.len() >= 32 {
                    let Some(k) = cc.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else { break };
                    cc.remove(&k);
                }
                if !c.hot.is_empty() || !c.new.is_empty() {
                    cc.insert(key, (std::time::Instant::now(), c.clone()));
                }
                to_json(c)
            }
            "pic" => {
                let info: MusicInfo = arg(&args, "info")?;
                if info.source == "local" {
                    return Ok(info.meta.pic_url.map(Value::String).unwrap_or(Value::Null));
                }
                to_json(on_source!(info.source.as_str(), pic(&info))?)
            }
            "resizePic" => {
                let s = src()?;
                let url: String = arg(&args, "url")?;
                let px = arg_or(&args, "px", 600u32);
                Ok(json!(on_source_sync!(s.as_str(), resize_pic(&url, px))))
            }
            "leaderboards" => {
                let s = src()?;
                to_json(on_source!(s.as_str(), leaderboards())?)
            }
            "leaderboardList" => {
                let s = src()?;
                let bangid: String = arg(&args, "bangid")?;
                let page = arg_or(&args, "page", 1u32).max(1);
                to_json(on_source!(s.as_str(), leaderboard_list(&bangid, page))?)
            }
            "songlistSorts" => {
                let s = src()?;
                to_json(on_source_sync!(s.as_str(), songlist_sorts()))
            }
            "songlistTags" => {
                let s = src()?;
                to_json(on_source!(s.as_str(), songlist_tags())?)
            }
            "songlistList" => {
                let s = src()?;
                let sort: String = arg_or(&args, "sortId", String::new());
                let tag: String = arg_or(&args, "tagId", String::new());
                let page = arg_or(&args, "page", 1u32).max(1);
                to_json(on_source!(s.as_str(), songlist_list(&sort, &tag, page))?)
            }
            "songlistSearch" => {
                let s = src()?;
                let kw: String = arg(&args, "keyword")?;
                let page = arg_or(&args, "page", 1u32).max(1);
                let limit = arg_or(&args, "limit", 0u32);
                to_json(on_source!(s.as_str(), songlist_search(&kw, page, limit))?)
            }
            "songlistDetail" => {
                let s = src()?;
                let id: String = arg(&args, "id")?;
                let page = arg_or(&args, "page", 1u32).max(1);
                to_json(on_source!(s.as_str(), songlist_detail(&id, page))?)
            }
            "musicUrl" => {
                let info: MusicInfo = arg(&args, "info")?;
                let quality: String = arg_or(&args, "quality", "320k".to_string());
                let r = self.music_url(&info, &quality, false).await.map(|(value, _)| value);
                // 平台健康度：拿到可播放链接才算成功（这也正是上游 `notePlayable` 的时机）。
                self.note_playable(&info.source, r.is_ok());
                r
            }
            "userApiList" => to_json(self.userapis.list()),
            "userApiStatus" => to_json(self.userapis.status()),
            "userApiImport" => {
                let script: String = arg(&args, "script")?;
                to_json(self.userapis.import(&script).await?)
            }
            "userApiImportUrl" => {
                let url: String = arg(&args, "url")?;
                let script = fetch_user_script(&url).await?;
                to_json(self.userapis.import(&script).await?)
            }
            "userApiRemove" => {
                let id: String = arg(&args, "id")?;
                self.userapis.remove(&id).await?;
                to_json(self.userapis.list())
            }
            "userApiActivate" => {
                let id: Option<String> = arg_or(&args, "id", None);
                self.userapis.activate(id.as_deref()).await;
                to_json(self.userapis.status())
            }
            // 启动用：恢复用户上次选的首选源 + 预热其余源做备用池。
            "userApiRestore" => {
                self.userapis.restore().await;
                to_json(self.userapis.status())
            }
            "audioCached" => {
                let song_id: String = arg(&args, "songId")?;
                let quality: String = arg_or(&args, "quality", "320k".to_string());
                match self.audio.lookup(&song_id, &quality) {
                    Some(h) => to_json(h),
                    None => Ok(Value::Null),
                }
            }
            "audioCacheSave" => {
                let song_id: String = arg(&args, "songId")?;
                let quality: String = arg_or(&args, "quality", "320k".to_string());
                let url: String = arg(&args, "url")?;
                let via: Option<String> = arg_or(&args, "via", None);
                self.audio.save(&song_id, &quality, &url, via).await?;
                match self.audio.lookup(&song_id, &quality) {
                    Some(h) => to_json(h),
                    None => Ok(Value::Null),
                }
            }
            "audioCacheDrop" => {
                let key: String = arg(&args, "key")?;
                self.audio.drop_key(&key);
                Ok(Value::Bool(true))
            }
            "audioCacheInfo" => {
                let (bytes, count) = self.audio.info();
                Ok(json!({ "bytes": bytes, "count": count, "label": lx_core::util::size_format(bytes) }))
            }
            "metadataCacheClear" => {
                self.lyric_cache.lock().unwrap().clear();
                self.comment_cache.lock().unwrap().clear();
                *self.tx_page.lock().unwrap() = None;
                let root = self.data_dir.clone();
                tokio::task::spawn_blocking(move || cover::clear(&root)).await??;
                Ok(Value::Bool(true))
            }
            "audioCacheClear" => {
                self.audio.clear();
                Ok(Value::Bool(true))
            }
            "audioLocalBase" => match *self.audio_port.lock().unwrap() {
                Some(p) => Ok(Value::String(format!("http://127.0.0.1:{p}"))),
                None => Ok(Value::Null),
            },
            // —— 下载（用户资产，落盘到下载目录，不同于会被淘汰的播放缓存）——
            "downloadDir" => Ok(Value::String(self.downloads.dir().to_string_lossy().into_owned())),
            "downloadSetDir" => {
                let dir: String = arg(&args, "dir")?;
                self.downloads.set_dir(&self.store, &dir)?;
                // 下载目录也进本地音乐：用户不用再手动「添加文件夹」。
                let _ = self.local.add_dir(&self.store, &dir);
                Ok(Value::String(dir))
            }
            "downloadTasks" => to_json(self.downloads.tasks()),
            "downloadSummary" => Ok(self.downloads.summary()),
            "downloadClear" => {
                self.downloads.clear();
                to_json(self.downloads.tasks())
            }
            "downloadRemove" => {
                let id: String = arg(&args, "id")?;
                self.downloads.remove(&id);
                to_json(self.downloads.tasks())
            }
            // 调用方（app）负责取链接/歌词/封面，这里只收结果并排队落盘：
            // 这样服务层不用反方向依赖“取链”的流程，下载与播放两条链互不干扰。
            "downloadAdd" => {
                let song: MusicInfo = arg(&args, "song")?;
                let quality: String = arg_or(&args, "quality", "320k".to_string());
                let url: String = arg(&args, "url")?;
                lx_core::public_net::validate(&reqwest::Url::parse(&url)?)?;
                let total: Option<u64> = arg_or(&args, "total", None);
                let mime: Option<String> = arg_or(&args, "mime", None);
                let lyric: Option<String> = arg_or(&args, "lyric", None);
                let pic: Option<String> = arg_or(&args, "pic", None);
                // 封面字节（base64 传入；拿不到不影响下载）。
                let pic_bytes = pic
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| {
                        use base64::Engine as _;
                        base64::engine::general_purpose::STANDARD.decode(s).ok()
                    });
                // 下载目录自动加入本地音乐（下载的歌马上能在「本地音乐」里看到）。
                let dir = self.downloads.dir();
                std::fs::create_dir_all(&dir).ok();
                let _ = self.local.add_dir(&self.store, &dir.to_string_lossy());
                self.downloads.enqueue(song, quality, url, total, mime, lyric, pic_bytes);
                to_json(self.downloads.tasks())
            }
            "localDirs" => to_json(self.local.dirs()),
            "localAddDir" => {
                let dir: String = arg(&args, "dir")?;
                to_json(self.local.add_dir(&self.store, &dir)?)
            }
            "localRemoveDir" => {
                let dir: String = arg(&args, "dir")?;
                to_json(self.local.remove_dir(&self.store, &dir)?)
            }
            // Reading tags of thousands of files blocks; keep it off the async workers.
            "localScan" => {
                let dirs = self.local.dir_paths();
                to_json(tokio::task::spawn_blocking(move || local::scan(&dirs)).await?)
            }
            "localSong" => {
                let path: String = arg(&args, "path")?;
                to_json(local::song_from(&self.local.allowed(&path)?))
            }
            "localEditTags" => {
                let p = self.local.allowed(&arg::<String>(&args, "path")?)?;
                let name: String = arg_or(&args, "name", String::new());
                let singer: String = arg_or(&args, "singer", String::new());
                let album: String = arg_or(&args, "album", String::new());
                if name.trim().is_empty() {
                    bail!("歌名不能为空");
                }
                let song = tokio::task::spawn_blocking(move || -> Result<MusicInfo> {
                    local::write_tags(&p, &name, &singer, &album)?;
                    Ok(local::song_from(&p))
                })
                .await??;
                to_json(song)
            }
            "localSrc" => {
                let path: String = arg(&args, "path")?;
                Ok(Value::String(self.local.token_for(&path)?))
            }
            #[cfg(feature = "bili-metadata")]
            "biliFind" => {
                let text: String = arg(&args, "text")?;
                self.bili.find(&text).await
            }
            #[cfg(feature = "bili-metadata")]
            "biliSearch" => {
                let kw: String = arg(&args, "keyword")?;
                self.bili.search(&kw, arg_or(&args, "page", 1u32).max(1)).await
            }
            #[cfg(feature = "bili-metadata")]
            "biliVideo" => {
                let bvid: String = arg(&args, "bvid")?;
                self.bili.video(&bvid).await
            }
            #[cfg(feature = "bili")]
            "biliDownload" => {
                let bvid: String = arg(&args, "bvid")?;
                let pages: Vec<u32> = arg_or(&args, "pages", Vec::new());
                let dir = self.bili.dir(&self.store, &self.data_dir);
                std::fs::create_dir_all(&dir).map_err(|e| anyhow!("建不了下载文件夹 {}：{e}", dir.display()))?;
                // Downloads play from the local library, which only serves its own folders.
                self.local.add_dir(&self.store, &dir.to_string_lossy())?;
                to_json(self.bili.download(&bvid, &pages, dir).await?)
            }
            #[cfg(feature = "bili")]
            "biliTasks" => to_json(self.bili.tasks()),
            #[cfg(feature = "bili")]
            "biliClearTasks" => {
                self.bili.clear();
                to_json(self.bili.tasks())
            }
            #[cfg(feature = "bili")]
            "biliDir" => Ok(Value::String(self.bili.dir(&self.store, &self.data_dir).to_string_lossy().into_owned())),
            #[cfg(feature = "bili")]
            "biliSetDir" => {
                let dir: String = arg(&args, "dir")?;
                if !std::path::Path::new(&dir).is_dir() {
                    bail!("{dir} 不是文件夹");
                }
                self.bili.set_dir(&self.store, &dir)?;
                Ok(Value::String(dir))
            }
            "storeGet" => {
                let key: String = arg(&args, "key")?;
                self.store.get(&key)
            }
            "storeSet" => {
                let key: String = arg(&args, "key")?;
                self.store.set(&key, &args["value"])?;
                Ok(Value::Bool(true))
            }
            other => bail!("unknown command: {other}"),
        }
    }

    /// Asks the preferred custom source first (as before: up to two qualities,
    /// 30 s each), then all other loaded sources at once; the first good link wins.
    ///
    /// Playback consumes the validated response directly. URL-only callers
    /// retain the small range check. Both paths reject placeholder clips.
    pub async fn playback_url(&self, info: &MusicInfo, want: &str) -> Result<ResolvedAudio> {
        let result = self.music_url(info, want, true).await;
        self.note_playable(&info.source, result.is_ok());
        result
    }

    /// Cache identity is the canonical id, including any platform-specific suffix.
    pub fn playback_cache_id(info: &MusicInfo) -> &str {
        &info.id
    }

    pub fn has_playback_sources(&self) -> bool {
        self.userapis.loaded() > 0
    }

    async fn music_url(&self, info: &MusicInfo, want: &str, playback: bool) -> Result<ResolvedAudio> {
        if info.source == "local" {
            bail!("本地歌曲不需要播放链接");
        }
        let ids = self.userapis.ranked_ids(&info.source);
        let Some((first, rest)) = ids.split_first() else {
            if self.userapis.loaded() == 0 {
                bail!("还没有可用的自定义源。到「设置 → 自定义源」导入一个 LX 兼容的自定义源脚本后再播放。");
            }
            bail!("已导入的自定义源都不支持这个平台");
        };
        let (spare, primary_err) = match self.pick_from(first, info, want, PRIMARY_TIMEOUT, playback).await {
            Ok(p) if p.checked => return Ok(self.picked(first, info, p)),
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(e)),
        };

        let mut racing: futures::stream::FuturesUnordered<_> = rest
            .iter()
            .map(|id| async move {
                let r = tokio::time::timeout(FALLBACK_BUDGET, self.pick_from(id, info, want, FALLBACK_BUDGET, playback))
                    .await
                    .unwrap_or_else(|_| Err(anyhow!("自定义源请求超时")));
                (id, r)
            })
            .collect();
        let mut failed = 0;
        while let Some((id, r)) = futures::StreamExt::next(&mut racing).await {
            match r {
                Ok(p) if p.checked => {
                    self.userapis.note(&format!("首选源没拿到可用链接，已改用「{}」", self.userapis.name_of(id)));
                    return Ok(self.picked(id, info, p));
                }
                Ok(_) | Err(_) => failed += 1,
            }
        }
        if let Some(p) = spare {
            return Ok(self.picked(first, info, p));
        }
        let e = primary_err.unwrap_or_else(|| anyhow!("所有自定义源都没拿到播放链接"));
        if failed > 0 {
            bail!("{e}（另外 {failed} 个自定义源也没拿到）");
        }
        Err(e)
    }

    /// Asks one source, walking down at most two qualities.
    async fn pick_from(&self, id: &str, info: &MusicInfo, want: &str, timeout: Duration, playback: bool) -> Result<Pick> {
        let rt = self.userapis.runtime_of(id).ok_or_else(|| anyhow!("自定义源未就绪"))?;
        let qs = userapi::qualities_for(&rt, info, want);
        if qs.is_empty() {
            self.userapis.record(id, false);
            bail!("自定义源「{}」没有这首歌可用的音质", rt.meta.name);
        }
        let mut last_err = None;
        let mut spare = None;
        for q in qs {
            match rt.music_url_timed(info, &q, timeout).await {
                Ok(url) => {
                    let expect = audiocache::declared_size(info, &q);
                    match audiocache::probe(&url, expect, playback).await {
                        Ok((audiocache::Link::Good, start)) => {
                            self.userapis.record(id, true);
                            return Ok(Pick { url, quality: q, start, checked: true });
                        }
                        Ok((audiocache::Link::Placeholder(actual), _)) => {
                            // Never keep this as a spare: it is a fixed 24 s TTS clip,
                            // not the song. Skip it so the lower quality is tried.
                            last_err = Some(anyhow!(
                                "自定义源「{}」给的链接只有 {} 字节（占位音/试听片段）",
                                rt.meta.name,
                                actual
                            ));
                        }
                        Err(e) => {
                            last_err = Some(anyhow!("自定义源「{}」给的链接打不开：{e:#}", rt.meta.name));
                            spare.get_or_insert(Pick { url, quality: q, start: None, checked: false });
                        }
                    }
                }
                Err(e) => {
                    let hung = e.to_string().contains("超时");
                    last_err = Some(e);
                    // A hung script will not answer a lower quality any faster.
                    if hung {
                        break;
                    }
                }
            }
        }
        self.userapis.record(id, false);
        match spare {
            Some(p) => Ok(p),
            None => Err(last_err.unwrap_or_else(|| anyhow!("自定义源「{}」没拿到播放链接", rt.meta.name))),
        }
    }

    /// The reply for the UI, and a background copy into the audio cache.
    fn picked(&self, id: &str, info: &MusicInfo, p: Pick) -> ResolvedAudio {
        let via = self.userapis.name_of(id);
        let fallback = self.userapis.active_id().as_deref() != Some(id);
        let cache = Arc::clone(&self.audio);
        let (song, quality, url, name) = (Self::playback_cache_id(info).to_owned(), p.quality.clone(), p.url.clone(), via.clone());
        tokio::spawn(async move {
            // Let the player get its first bytes before a second download competes.
            tokio::time::sleep(Duration::from_secs(8)).await;
            let _ = cache.save(&song, &quality, &url, Some(name)).await;
        });
        (json!({ "url": p.url, "quality": p.quality, "via": via, "fallback": fallback }), p.start)
    }

    /// Requests to the loopback server: `/audio?k=` (cache) and `/local?k=`
    /// (local music, by token). None for any other path.
    pub async fn loopback(&self, url: &str, range: Option<&str>, head: bool) -> Option<Result<AudioBody>> {
        let (route, query) = url.split_once('?')?;
        let key = query
            .split('&')
            .find_map(|kv| kv.split_once('=').filter(|(a, _)| *a == "k").map(|(_, v)| v.to_string()))
            .and_then(|v| lx_core::urlencoding::decode(&v).ok().map(|s| s.into_owned()))
            .unwrap_or_default();
        Some(match route {
            "/audio" => self.audio.serve(&key, range, head).await,
            "/local" => match self.local.path_of(&key) {
                Some(p) => audiocache::serve_file(&p, local::mime_for(&p).into(), range, head).await,
                None => Err(anyhow!("unknown token")),
            },
            _ => return None,
        })
    }


    /// Rewrites a cover URL to about `px` when its platform's CDN can size it.
    pub fn sized_pic(source: &str, url: &str, px: u32) -> String {
        match source {
            "kw" => lx_kw::resize_pic(url, px),
            "kg" => lx_kg::resize_pic(url, px),
            "tx" => lx_tx::resize_pic(url, px),
            "wy" => lx_wy::resize_pic(url, px),
            "mg" => lx_mg::resize_pic(url, px),
            _ => url.to_string(),
        }
    }

    /// Fetches a cover through a small disk cache, optionally resized for its
    /// platform first. Returns (bytes, content type).
    pub async fn image_sized(&self, url: &str, source: Option<&str>, px: Option<u32>) -> Result<(Vec<u8>, String)> {
        let url = match (source, px) {
            (Some(s), Some(px)) => Self::sized_pic(s, url, px),
            _ => url.to_string(),
        };
        self.image(&url).await
    }

    /// Fetches a cover through a small disk cache. Returns (bytes, content type).
    pub async fn image(&self, url: &str) -> Result<(Vec<u8>, String)> {
        if let Some(path) = url.strip_prefix("localcover:") {
            let path = self.local.allowed(path)?;
            return tokio::task::spawn_blocking(move || local::cover(&path)).await?;
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            bail!("bad image url");
        }
        let mut parsed = reqwest::Url::parse(url)?;
        lx_core::public_net::validate(&parsed)?;
        if parsed.scheme() == "http" {
            parsed.set_scheme("https").map_err(|_| anyhow!("图片地址无效"))?;
        }
        let bytes = cover::load(&self.data_dir, parsed).await?;
        let ct = sniff_image(&bytes).to_string();
        Ok((bytes, ct))
    }
}

fn audio_loopback_thread(svc: Arc<Service>, server: tiny_http::Server) {
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(_) => return,
    };
    let handle = rt.handle().clone();
    for req in server.incoming_requests() {
        let svc = svc.clone();
        let handle = handle.clone();
        std::thread::spawn(move || {
            // No CORS headers: `<audio>` needs none, and without them other pages
            // on this machine cannot read what this server returns.
            let resp = loopback_response(&handle, &svc, &req)
                .unwrap_or_else(|| tiny_http::Response::from_string("not found").with_status_code(404));
            let _ = req.respond(resp);
        });
    }
}

/// The loopback server's answer to `req` (`/audio?k=`, `/local?k=`), or None for
/// another path. Shared by the app and the dev bridge.
pub fn loopback_response(
    handle: &tokio::runtime::Handle,
    svc: &Service,
    req: &tiny_http::Request,
) -> Option<tiny_http::Response<std::io::Cursor<Vec<u8>>>> {
    let range = req.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().to_string());
    let head = *req.method() == tiny_http::Method::Head;
    let body = match handle.block_on(svc.loopback(req.url(), range.as_deref(), head))? {
        Ok(b) => b,
        Err(_) => return Some(tiny_http::Response::from_string("not found").with_status_code(404)),
    };
    let header = |k: &str, v: &str| tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).ok();
    let cl = if head { body.end.saturating_sub(body.start).saturating_add(1) } else { body.bytes.len() as u64 };
    let mut r = tiny_http::Response::from_data(body.bytes).with_status_code(body.status);
    for h in [
        header("Content-Type", &body.mime),
        header("Accept-Ranges", "bytes"),
        header("Content-Length", &cl.to_string()),
        (body.status == 206).then(|| header("Content-Range", &format!("bytes {}-{}/{}", body.start, body.end, body.total))).flatten(),
    ]
    .into_iter()
    .flatten()
    {
        r.add_header(h);
    }
    Some(r)
}

fn sniff_image(b: &[u8]) -> &'static str {
    match b {
        [0xFF, 0xD8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "application/octet-stream",
    }
}

async fn fetch_user_script(raw: &str) -> Result<String> {
    let url = reqwest::Url::parse(raw).map_err(|_| anyhow!("链接格式无效"))?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        bail!("仅支持不含登录信息的 HTTPS 脚本直链");
    }
    lx_core::public_net::validate(&url)?;
    let mut response = lx_core::public_net::client(false)?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send().await.map_err(|_| anyhow!("脚本请求失败"))?;
    if !response.status().is_success() {
        bail!("脚本请求未成功，请使用 HTTPS 直链");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| anyhow!("脚本读取失败"))? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            bail!("远程脚本超过 2 MiB");
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| anyhow!("脚本需要 UTF-8 编码"))
}

#[cfg(test)]
mod shell_tests {
    use super::*;

    #[tokio::test]
    async fn metadata_cleanup_preserves_library_and_downloads() {
        let path = std::env::temp_dir().join(format!("rlx-clear-test-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let svc = Service::new(path.clone()).unwrap();
        svc.store.set("library", &json!({"saved":1})).unwrap();
        let keep = path.join("user-download");
        std::fs::write(&keep,b"fixture").unwrap();
        *svc.tx_page.lock().unwrap() = Some(SearchPage {
            keyword:"test".into(),page:1,limit:1,at:std::time::Instant::now(),result:json!({})
        });
        svc.call("metadataCacheClear",json!({})).await.unwrap();
        assert!(svc.tx_page.lock().unwrap().is_none());
        assert_eq!(svc.store.get("library").unwrap(),json!({"saved":1}));
        assert!(keep.exists());
        drop(svc);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn recent_search_matches_exact_request_only() {
        let mut page = SearchPage { keyword: "test".into(), page: 1, limit: 10,
            at: std::time::Instant::now(), result: json!({"list":[{}]}) };
        assert!(page.get("test",1,10).is_some());
        assert!(page.get("test",2,10).is_none());
        assert!(page.get("test",1,30).is_none());
        assert!(page.get("other",1,10).is_none());
        page.at -= Duration::from_secs(31);
        assert!(page.get("test",1,10).is_none());
    }

    #[tokio::test]
    async fn optional_service_commands_match_features() {
        let path = std::env::temp_dir().join(format!("rlx-commands-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let svc = Service::new(path.clone()).unwrap();
        // Empty arguments stop enabled network commands before they contact a server.
        for (name, enabled) in [
            ("biliFind", cfg!(feature = "bili-metadata")),
            ("biliSearch", cfg!(feature = "bili-metadata")),
            ("biliVideo", cfg!(feature = "bili-metadata")),
            ("biliDownload", cfg!(feature = "bili")),
            ("biliSetDir", cfg!(feature = "bili")),
        ] {
            let error = svc.call(name, json!({})).await.unwrap_err().to_string();
            assert_eq!(error.starts_with("unknown command:"), !enabled, "{name}");
        }
        for name in ["biliTasks", "biliDir", "biliClearTasks"] {
            assert_eq!(svc.call(name, json!({})).await.is_ok(), cfg!(feature = "bili"), "{name}");
        }
        drop(svc);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn empty_profile_has_no_provider() {
        let path = std::env::temp_dir().join(format!("rlx-shell-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let svc = Service::new(path.clone()).unwrap();
        assert_eq!(svc.call("userApiList", json!({})).await.unwrap(), json!([]));
        svc.call("userApiRestore", json!({})).await.unwrap();
        assert!(!svc.has_playback_sources());
        #[cfg(not(feature = "bili"))]
        assert!(svc.call("biliTasks", json!({})).await.is_err());
        for platform in ["kw", "kg", "tx", "wy", "mg"] {
            let args = json!({"info":{"source":platform,"id":"test","name":"test","singer":"","meta":{}}});
            let err = svc.call("musicUrl", args).await.unwrap_err();
            assert!(err.to_string().contains("还没有可用的自定义源"), "{err}");
        }
        drop(svc);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn script_transport_blocks_private_hosts() {
        for url in ["https://localhost/", "https://[::1]/", "https://127.0.0.1/"] {
            assert!(fetch_user_script(url).await.unwrap_err().to_string().contains("公网"));
        }
    }

    #[tokio::test]
    async fn script_transport_rejects_insecure_or_credentialed_urls() {
        for url in ["http://example.invalid/", "https://user@example.invalid/", "file:///test"] {
            assert!(fetch_user_script(url).await.unwrap_err().to_string().contains("HTTPS"));
        }
    }
}
