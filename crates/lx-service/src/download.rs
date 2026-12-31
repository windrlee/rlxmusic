//! 下载：把在线歌曲存成本地音频文件（参考官方「下载」页 + AM 的行内下载按钮）。
//!
//! 与「播放缓存」（`audiocache.rs`）的区别：
//! - 缓存是**临时**的，会被 LRU 淘汰、用户随时可清；
//! - 下载是**用户资产**，落到用户选的目录（默认 `~/Music/RLxMusic Community`），带标签/封面/歌词，
//!   随后被「本地音乐」扫到（`local.rs` 的 `localAddDir` 会自动加这个目录）。
//!
//! 任务模型借官方 `store/download`：排队 → 下载 → 写标签 → 完成/失败，
//! 进度（已下/总量）在前端画进度环（AM 的 `DlState.vue`）。

use crate::local::write_tags;
use crate::Store;
use lx_core::{anyhow, bail, MusicInfo, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use std::time::Duration;

const DIR_KEY: &str = "downloadDir";
const MAX_TASKS: usize = 500;
const PARALLEL: usize = 2;

/// 一首歌的下载状态（字段命名与官方 `LX.Download.ListItem` 接近）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// 任务 id = 歌曲 id（同一首歌只留一条任务）。
    pub id: String,
    pub song_id: String,
    pub name: String,
    pub singer: String,
    pub source: String,
    pub pic: Option<String>,
    /// 请求的音质。
    pub quality: String,
    /// "queued" | "running" | "done" | "error"
    pub state: &'static str,
    pub done: u64,
    pub total: Option<u64>,
    /// 已落盘的文件路径（完成后才有）。
    pub path: Option<String>,
    pub error: Option<String>,
    // 每次排队均使用独立身份，同一歌曲删除后重加也不会串写进度。
    #[serde(skip)]
    cancel: Arc<Notify>,
}

pub struct Downloads {
    /// 下载目录（运行期可改：`downloadSetDir` 同时写 store 与这里）。
    dir: Mutex<PathBuf>,
    tasks: Arc<TaskList>,
    slots: Arc<tokio::sync::Semaphore>,
}

fn default_dir() -> PathBuf {
    match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => PathBuf::from(home).join("Music").join("RLxMusic Community"),
        None => std::env::temp_dir().join("RLxMusic Community"),
    }
}

#[derive(Default)]
struct TaskList {
    rows: Mutex<Vec<Task>>,
    revision: AtomicU64,
}

impl TaskList {
    fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }

    fn update(&self, key: &Arc<Notify>, f: impl FnOnce(&mut Task)) {
        let mut rows = self.rows.lock().unwrap();
        if let Some(t) = rows.iter_mut().find(|t| Arc::ptr_eq(&t.cancel, key)) {
            f(t);
            self.changed();
        }
    }
}

// 排队和传输均在同一任务内串行等待。notify_one 的许可可跨过两次等待之间的空隙。
async fn until_removed<T>(cancel: &Notify, work: impl std::future::Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancel.notified() => None,
        result = work => Some(result),
    }
}

// 在网络错误、写入失败、取消或异步任务被丢弃时清理临时文件。
struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 文件名里不能出现的字符换成下划线（Windows 更严，统一处理）。
pub fn safe_name(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\n' | '\r' | '\t' | '\0' => '_',
            _ => c,
        })
        .collect();
    // Windows 不允许文件名以点/空格结尾。
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        out = "audio".into();
    }
    // 控制总长（常见文件系统 255 字节上限，中文占 3 字节）。
    while out.len() > 120 {
        out.pop();
    }
    out
}

/// `歌手 - 歌名`（与 `local.rs` 的 `split_stem` 解析回来的顺序一致）。
pub fn file_stem(song: &MusicInfo) -> String {
    let name = song.name.trim();
    let singer = song.singer.trim();
    if singer.is_empty() {
        safe_name(name)
    } else {
        safe_name(&format!("{singer} - {name}"))
    }
}

/// 扩展名跟 MIME 走（下载完 `sniff_audio` 给的）。
pub fn ext_for(mime: &str) -> &'static str {
    match mime {
        "audio/mpeg" => "mp3",
        "audio/flac" => "flac",
        "audio/mp4" => "m4a",
        "audio/ogg" => "ogg",
        "audio/wav" => "wav",
        _ => "mp3",
    }
}

impl Downloads {
    pub fn new(store: &Store) -> Self {
        let dir = store
            .get(DIR_KEY)
            .ok()
            .and_then(|v| v.as_str().map(PathBuf::from))
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(default_dir);
        Self {
            dir: Mutex::new(dir),
            tasks: Arc::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(PARALLEL)),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.dir.lock().unwrap().clone()
    }

    pub fn set_dir(&self, store: &Store, dir: &str) -> Result<()> {
        let p = PathBuf::from(dir);
        if !p.is_dir() {
            bail!("{dir} 不是文件夹");
        }
        *self.dir.lock().unwrap() = p;
        store.set(DIR_KEY, &Value::from(dir))
    }

    pub fn tasks(&self) -> Vec<Task> {
        self.tasks.rows.lock().unwrap().clone()
    }

    /// 未变化时只读一次原子值。快照和版本在同一把锁下取得。
    pub fn snapshot_if_changed(&self, revision: &mut u64) -> Option<Vec<Task>> {
        if self.tasks.revision.load(Ordering::Acquire) == *revision {
            return None;
        }
        let rows = self.tasks.rows.try_lock().ok()?;
        *revision = self.tasks.revision.load(Ordering::Relaxed);
        Some(rows.clone())
    }

    fn remove_matching(&self, matches: impl Fn(&Task) -> bool) {
        let mut rows = self.tasks.rows.lock().unwrap();
        let old_len = rows.len();
        rows.retain(|t| {
            if !matches(t) {
                return true;
            }
            t.cancel.notify_one();
            false
        });
        if rows.len() != old_len {
            self.tasks.changed();
        }
    }

    pub fn clear(&self) {
        self.remove_matching(|t| !matches!(t.state, "queued" | "running"));
    }

    /// 未落盘的取消，已落盘的仅移除记录。
    pub fn remove(&self, id: &str) {
        self.remove_matching(|t| t.id == id);
    }

    /// 排队下载：`url` 是已经拿到的音频直链，`quality` 是实际音质。
    /// 同一首歌已在下/已下完就跳过（失败的可重试）。
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue(
        &self,
        song: MusicInfo,
        quality: String,
        url: String,
        total_hint: Option<u64>,
        mime_hint: Option<String>,
        lyric_text: Option<String>,
        pic_bytes: Option<Vec<u8>>,
    ) {
        let id = song.id.clone();
        let cancel = Arc::new(Notify::new());
        {
            let mut tasks = self.tasks.rows.lock().unwrap();
            if tasks.iter().any(|t| t.id == id && t.state != "error") {
                return;
            }
            tasks.retain(|t| t.id != id);
            tasks.insert(
                0,
                Task {
                    id: id.clone(),
                    song_id: song.meta.song_id.clone(),
                    name: song.name.clone(),
                    singer: song.singer.clone(),
                    source: song.source.clone(),
                    pic: song.meta.pic_url.clone(),
                    quality: quality.clone(),
                    state: "queued",
                    done: 0,
                    total: total_hint,
                    path: None,
                    error: None,
                    cancel: cancel.clone(),
                },
            );
            trim_history(&mut tasks);
            self.tasks.changed();
        }
        let tasks = self.tasks.clone();
        let slots = self.slots.clone();
        let dir = self.dir();
        tokio::spawn(async move {
            let Some(Ok(_slot)) = until_removed(&cancel, slots.acquire_owned()).await else {
                return;
            };
            tasks.update(&cancel, |t| t.state = "running");
            let transfer = download_one(
                &tasks,
                &cancel,
                &dir,
                &song,
                &quality,
                &url,
                mime_hint.as_deref(),
                lyric_text,
                pic_bytes,
            );
            let Some(r) = until_removed(&cancel, transfer).await else {
                return;
            };
            tasks.update(&cancel, |t| match r {
                Ok(path) => {
                    t.state = "done";
                    t.path = Some(path.to_string_lossy().into_owned());
                    if let Some(n) = t.total {
                        t.done = n;
                    }
                }
                Err(e) => {
                    t.state = "error";
                    t.error = Some(format!("{e:#}"));
                }
            });
            let mut rows = tasks.rows.lock().unwrap();
            if trim_history(&mut rows) {
                tasks.changed();
            }
        });
    }

    /// 去掉正在下载的半成品文件（清任务时用）。
    pub fn cancel_pending(&self) {
        self.remove_matching(|t| matches!(t.state, "queued" | "running"));
    }

    /// 摘要（给侧栏/设置页显示）。
    pub fn summary(&self) -> Value {
        let tasks = self.tasks.rows.lock().unwrap();
        let running = tasks.iter().filter(|t| t.state == "running").count();
        let queued = tasks.iter().filter(|t| t.state == "queued").count();
        let done = tasks.iter().filter(|t| t.state == "done").count();
        let error = tasks.iter().filter(|t| t.state == "error").count();
        json!({
            "running": running,
            "queued": queued,
            "done": done,
            "error": error,
            "total": tasks.len(),
        })
    }
}

// 达到历史上限时只淘汰已结束的任务，不能丢失仍在运行的取消句柄。
fn trim_history(rows: &mut Vec<Task>) -> bool {
    let old = rows.len();
    while rows.len() > MAX_TASKS {
        let Some(i) = rows.iter().rposition(|t| !matches!(t.state, "queued" | "running")) else {
            break;
        };
        rows.remove(i);
    }
    old != rows.len()
}

/// 下载一首到 `dir/<歌手 - 歌名>.<ext>`，写标签，返回落盘路径。
async fn download_one(
    tasks: &TaskList,
    key: &Arc<Notify>,
    dir: &Path,
    song: &MusicInfo,
    quality: &str,
    url: &str,
    mime_hint: Option<&str>,
    lyric_text: Option<String>,
    pic_bytes: Option<Vec<u8>>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| anyhow!("建不了下载文件夹 {}：{e}", dir.display()))?;
    let resp = lx_core::http::audio_request(url)
        .header("User-Agent", lx_core::http::UA_DESKTOP)
        .header("Accept", "*/*")
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|e| anyhow!("下载请求失败：{}", e.without_url()))?;
    if !resp.status().is_success() {
        bail!("下载失败：HTTP {}", resp.status());
    }
    let total = resp.content_length();
    let nonce = getrandom::u64().map_err(|e| anyhow!("临时文件名生成失败：{e}"))?;
    let tmp = dir.join(format!(".rlx-{nonce:016x}.part"));
    let handle = std::fs::File::create_new(&tmp).map_err(|e| anyhow!("创建文件失败：{e}"))?;
    let _partial = PartialFile(tmp.clone());
    // 扩展名先按 mime hint 猜，拿到首块后按 `sniff_audio` 修正。
    let mut resp = resp;
    let mut written: u64 = 0;
    let mut mime = String::new();
    {
        use std::io::Write as _;
        let mut file = handle;
        loop {
            let chunk = match resp.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => bail!("下载中断：{e}"),
            };
            if written == 0 {
                if matches!(chunk.first(), Some(b'<' | b'{' | b'[')) {
                    bail!("返回的不是音频（HTML/JSON）");
                }
                mime = crate::audiocache::sniff_audio(&chunk).to_string();
                if mime == "application/octet-stream" {
                    mime = mime_hint.unwrap_or("audio/mpeg").to_string();
                }
            }
            written += chunk.len() as u64;
            if written > 600 * 1024 * 1024 {
                bail!("文件过大（>600MB）");
            }
            file.write_all(&chunk).map_err(|e| anyhow!("写文件失败：{e}"))?;
            tasks.update(key, |t| {
                t.done = written;
                if t.total.is_none() {
                    t.total = total;
                }
            });
        }
        file.flush()?;
    }
    if written < 8 * 1024 {
        bail!("文件太小（{written} 字节），不像音频");
    }
    // 按实际音质校验占位音（24s TTS 片段不该当成下载成功）。
    if let Some(exp) = crate::audiocache::declared_size(song, quality) {
        if exp > 0 && written * 4 < exp {
            bail!("文件只有 {written} 字节，远小于 {quality} 应有大小，像是占位音");
        }
    }
    let ext = ext_for(&mime);
    // 发布与移除互斥；移除先完成时绝不能再提交旧文件。
    let out = {
        let rows = tasks.rows.lock().unwrap();
        if !rows.iter().any(|t| Arc::ptr_eq(&t.cancel, key)) {
            bail!("已取消");
        }
        let stem = file_stem(song);
        let out = (1..=9999)
            .map(|n| {
                if n == 1 {
                    dir.join(format!("{stem}.{ext}"))
                } else {
                    dir.join(format!("{stem}.{n}.{ext}"))
                }
            })
            .find(|p| !p.exists())
            .ok_or_else(|| anyhow!("同名文件过多"))?;
        std::fs::rename(&tmp, &out).map_err(|e| anyhow!("改名失败：{e}"))?;
        out
    };
    // 标签（尽力而为：失败不算下载失败，音频已经在了）。
    let album = song.meta.album_name.clone();
    let (name, singer) = (song.name.clone(), song.singer.clone());
    let out2 = out.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = write_tags(&out2, &name, &singer, &album);
    })
    .await;
    // 歌词：旁路 .lrc（读歌词走 `Service::call("lyric")` 的同一条路，不在这里重复实现）。
    // 封面由调用方在 `enqueue` 之前抓到字节后传进来（`pic_bytes`）。
    if let Some(l) = lyric_text {
        if !l.trim().is_empty() {
            let lrc_path = out.with_extension("lrc");
            let _ = std::fs::write(&lrc_path, l.as_bytes());
        }
    }
    if let Some(bytes) = pic_bytes {
        let out3 = out.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = embed_pic(&out3, bytes);
        })
        .await;
    }
    Ok(out)
}

/// 把封面塞进标签（`lofty` 的 Picture）。
fn embed_pic(path: &Path, bytes: Vec<u8>) -> Result<()> {
    use lofty::config::{ParseOptions, WriteOptions};
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::prelude::*;
    use lofty::probe::Probe;
    if bytes.is_empty() {
        return Ok(());
    }
    let mime = if bytes.starts_with(b"\x89PNG") {
        MimeType::Png
    } else {
        MimeType::Jpeg
    };
    let pic = Picture::unchecked(bytes)
        .pic_type(PictureType::CoverFront)
        .mime_type(mime)
        .build();
    let mut tf = Probe::open(path)?.options(ParseOptions::new()).read()?;
    let tt = tf.primary_tag_type();
    if tf.tag(tt).is_none() {
        tf.insert_tag(lofty::tag::Tag::new(tt));
    }
    if let Some(tag) = tf.tag_mut(tt) {
        tag.set_picture(0, pic);
    }
    tf.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names_strip_separators() {
        assert_eq!(safe_name("a/b:c*d?"), "a_b_c_d_");
        assert_eq!(safe_name("名字 "), "名字");
        assert_eq!(safe_name(""), "audio");
    }

    #[test]
    fn stem_is_artist_dash_name() {
        let mut s = MusicInfo::online("kw", "1", "晴天", "周杰伦");
        assert_eq!(file_stem(&s), "周杰伦 - 晴天");
        s.singer.clear();
        assert_eq!(file_stem(&s), "晴天");
    }

    #[test]
    fn ext_follows_mime() {
        assert_eq!(ext_for("audio/flac"), "flac");
        assert_eq!(ext_for("audio/mp4"), "m4a");
        assert_eq!(ext_for("audio/mpeg"), "mp3");
        assert_eq!(ext_for("application/octet-stream"), "mp3");
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn blocked() -> Downloads {
        Downloads {
            dir: Mutex::new(std::env::temp_dir()),
            tasks: Arc::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(0)),
        }
    }

    fn queue(dl: &Downloads, id: &str) -> String {
        let song = MusicInfo::online("kw", id, "test", "test");
        let key = song.id.clone();
        dl.enqueue(song, "320k".into(), String::new(), None, None, None, None);
        key
    }

    #[tokio::test]
    async fn idle_snapshots_and_retry_do_not_reuse_stale_progress() {
        let dl = blocked();
        let mut revision = 0;
        assert!(dl.snapshot_if_changed(&mut revision).is_none());
        let id = queue(&dl, "1");
        let old = dl.snapshot_if_changed(&mut revision).unwrap().pop().unwrap();
        assert!(dl.snapshot_if_changed(&mut revision).is_none());
        assert!(serde_json::to_value(&old).unwrap().get("cancel").is_none());
        dl.remove(&id);
        queue(&dl, "1");
        dl.tasks.update(&old.cancel, |task| task.done = 999);
        assert_eq!(dl.snapshot_if_changed(&mut revision).unwrap()[0].done, 0);
        dl.cancel_pending();
        assert!(dl.snapshot_if_changed(&mut revision).unwrap().is_empty());
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&old.cancel), 1);
    }

    #[tokio::test]
    async fn history_limit_preserves_active_transfers() {
        let dl = blocked();
        for i in 0..=MAX_TASKS {
            queue(&dl, &i.to_string());
        }
        let mut rows = dl.tasks.rows.lock().unwrap();
        assert_eq!(rows.len(), MAX_TASKS + 1);
        rows[3].state = "done";
        assert!(trim_history(&mut rows));
        assert_eq!(rows.len(), MAX_TASKS);
        assert!(rows.iter().all(|t| t.state == "queued"));
    }

    #[tokio::test]
    async fn removal_wakes_running_transfer_and_drops_partial_file() {
        let dl = blocked();
        let id = queue(&dl, "2");
        let task = dl.tasks().pop().unwrap();
        let path = std::env::temp_dir().join(format!("rlx-test-{}.part", getrandom::u64().unwrap()));
        let partial = PartialFile(path.clone());
        let file = std::fs::File::create_new(&path).unwrap();
        // 让真实排队任务停在获取许可之前，用独立通知模拟已持有连接的任务。
        let key = Arc::new(Notify::new());
        dl.tasks.update(&task.cancel, |t| {
            t.state = "running";
            t.cancel = key.clone();
        });
        let transfer = async {
            let _partial = partial;
            let _file = file;
            std::future::pending::<()>().await
        };
        let remove = async {
            tokio::task::yield_now().await;
            dl.remove(&id);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(until_removed(&key, transfer), remove)
        })
        .await
        .expect("transfer did not stop");
        assert!(result.is_none());
        assert!(!path.exists());
        assert!(dl.tasks().is_empty());
        task.cancel.notify_one();
    }
}
