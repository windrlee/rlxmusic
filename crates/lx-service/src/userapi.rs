// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! Imported custom sources: stored like LX (`gz_` + zlib/base64).
//!
//! One script is the user's preferred ("active") source; the others stay loaded
//! as a fallback pool that `Service::music_url` turns to when it fails.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use lx_core::{anyhow, bail, MusicInfo, Result};
use lx_userapi::{parse_script_info, InitInfo, LogLine, ScriptMeta, UpdateAlert, UserApiRuntime};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const QUALITY_ORDER: [&str; 4] = ["flac24bit", "flac", "320k", "128k"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserApiInfo {
    pub id: String,
    #[serde(flatten)]
    pub meta: ScriptMeta,
    /// `gz_` + base64(zlib(script)), same as LX.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStatus {
    pub id: String,
    /// none | ok | error
    pub status: String,
    pub message: Option<String>,
    pub ok: u32,
    pub fail: u32,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UserApiStatus {
    pub active_id: Option<String>,
    /// none | loading | ok | error
    pub status: String,
    pub message: Option<String>,
    pub sources: Option<InitInfo>,
    pub alert: Option<UpdateAlert>,
    pub logs: Vec<LogLine>,
    #[serde(default)]
    pub scripts: Vec<ScriptStatus>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SourceStat {
    ok: u32,
    fail: u32,
}

/// Laplace-smoothed success rate so a 1/1 source does not outrank a 40/50 one.
fn stat_score(s: &SourceStat) -> f64 {
    (s.ok as f64 + 1.0) / (s.ok as f64 + s.fail as f64 + 2.0)
}

#[derive(Clone)]
struct Stats {
    inner: Arc<Mutex<HashMap<String, SourceStat>>>,
    path: PathBuf,
}

impl Stats {
    fn load(path: PathBuf) -> Self {
        let map: HashMap<String, SourceStat> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { inner: Arc::new(Mutex::new(map)), path }
    }

    fn record(&self, id: &str, ok: bool) {
        {
            let mut m = self.inner.lock().unwrap();
            let s = m.entry(id.to_string()).or_default();
            if ok {
                s.ok = s.ok.saturating_add(1);
            } else {
                s.fail = s.fail.saturating_add(1);
            }
        }
        self.save();
    }

    fn get(&self, id: &str) -> SourceStat {
        self.inner.lock().unwrap().get(id).cloned().unwrap_or_default()
    }

    fn remove(&self, id: &str) {
        self.inner.lock().unwrap().remove(id);
        self.save();
    }

    fn save(&self) {
        let buf = {
            let Ok(m) = self.inner.lock() else { return };
            match serde_json::to_vec(&*m) {
                Ok(b) => b,
                Err(_) => return,
            }
        };
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, buf).is_ok() {
            let _ = std::fs::rename(tmp, &self.path);
        }
    }
}

pub struct UserApis {
    dir: PathBuf,
    list: Mutex<Vec<UserApiInfo>>,
    runtimes: Mutex<HashMap<String, Arc<UserApiRuntime>>>,
    errors: Mutex<HashMap<String, String>>,
    status: Mutex<UserApiStatus>,
    logs: Mutex<Vec<LogLine>>,
    stats: Stats,
}

fn deflate(script: &str) -> String {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(script.as_bytes());
    format!("gz_{}", B64.encode(e.finish().unwrap_or_default()))
}

fn inflate(stored: &str) -> Result<String> {
    if stored.len() > 3 * 1024 * 1024 {
        bail!("已保存的脚本过大");
    }
    match stored.strip_prefix("gz_") {
        Some(b) => {
            let raw = B64.decode(b)?;
            let mut s = String::new();
            flate2::read::ZlibDecoder::new(&raw[..]).take(2 * 1024 * 1024 + 1).read_to_string(&mut s)?;
            if s.len() > 2 * 1024 * 1024 {
                bail!("解压后的脚本超过 2 MiB");
            }
            Ok(s)
        }
        None if stored.len() > 2 * 1024 * 1024 => bail!("脚本超过 2 MiB"),
        None => Ok(stored.to_string()),
    }
}

/// Which source should be preferred on startup.
///
/// The one the user picked (recorded in `userapi/active`) wins; an `active` that
/// points at a source no longer in the list is ignored, and old data with no
/// `active` file at all keeps the previous behaviour (the first in the list).
fn pick_primary(saved: Option<&str>, ids: &[String]) -> Option<String> {
    saved
        .filter(|id| ids.iter().any(|x| x == id))
        .map(|s| s.to_string())
        .or_else(|| ids.first().cloned())
}

fn supports_music_url(rt: &UserApiRuntime, platform: &str) -> bool {
    rt.init.sources.get(platform).map(|c| c.actions.iter().any(|a| a == "musicUrl")).unwrap_or(false)
}

/// Qualities to ask `rt` for: from `want` down, ones both the song and the source
/// have, at most two (as LX does).
pub(crate) fn qualities_for(rt: &UserApiRuntime, info: &MusicInfo, want: &str) -> Vec<String> {
    let caps: &[String] = rt.init.sources.get(&info.source).map(|c| c.qualitys.as_slice()).unwrap_or(&[]);
    pick_qualities(info, want, caps)
}

fn pick_qualities(info: &MusicInfo, want: &str, caps: &[String]) -> Vec<String> {
    let has = |q: &str| info.meta._qualitys.contains_key(q) || info.meta.qualitys.iter().any(|x| x.ty == q);
    let start = QUALITY_ORDER.iter().position(|q| *q == want).unwrap_or(2);
    QUALITY_ORDER[start..]
        .iter()
        .filter(|q| caps.iter().any(|c| c == *q) && (info.meta.qualitys.is_empty() || has(q)))
        .take(2)
        .map(|q| q.to_string())
        .collect()
}

impl UserApis {
    pub fn new(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let list: Vec<UserApiInfo> = std::fs::read(dir.join("list.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Ok(Self {
            stats: Stats::load(dir.join("stats.json")),
            dir,
            list: Mutex::new(list),
            runtimes: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            status: Mutex::new(UserApiStatus { status: "none".into(), ..Default::default() }),
            logs: Mutex::new(Vec::new()),
        })
    }

    fn save(&self) -> Result<()> {
        let list = self.list.lock().unwrap();
        let tmp = self.dir.join(".list.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&*list)?)?;
        std::fs::rename(tmp, self.dir.join("list.json"))?;
        Ok(())
    }

    fn saved_active(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join("active")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub(crate) fn runtime_of(&self, id: &str) -> Option<Arc<UserApiRuntime>> {
        self.runtimes.lock().unwrap().get(id).cloned()
    }

    pub(crate) fn name_of(&self, id: &str) -> String {
        self.list
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.meta.name.clone())
            .or_else(|| self.runtime_of(id).map(|rt| rt.meta.name.clone()))
            .unwrap_or_else(|| id.to_string())
    }

    pub(crate) fn active_id(&self) -> Option<String> {
        self.status.lock().unwrap().active_id.clone()
    }

    pub(crate) fn loaded(&self) -> usize {
        self.runtimes.lock().unwrap().len()
    }

    pub(crate) fn record(&self, id: &str, ok: bool) {
        self.stats.record(id, ok);
    }

    /// Loaded sources that can resolve `platform`: the preferred one always first
    /// (the user picked it), the rest by success rate. A bad streak never demotes
    /// the preferred source: "not on this platform" or a region block counts as a
    /// failure too, and once demoted it would be asked last for every song.
    pub(crate) fn ranked_ids(&self, platform: &str) -> Vec<String> {
        let primary = self.status.lock().unwrap().active_id.clone();
        let runtimes = self.runtimes.lock().unwrap();
        let mut rest: Vec<(f64, String)> = runtimes
            .iter()
            .filter(|(id, rt)| Some(id.as_str()) != primary.as_deref() && supports_music_url(rt, platform))
            .map(|(id, _)| (stat_score(&self.stats.get(id)), id.clone()))
            .collect();
        rest.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
        let mut out = Vec::new();
        if let Some(p) = primary {
            if runtimes.get(&p).is_some_and(|rt| supports_music_url(rt, platform)) {
                out.push(p);
            }
        }
        out.extend(rest.into_iter().map(|(_, id)| id));
        out
    }

    pub(crate) fn note(&self, message: &str) {
        self.logs.lock().unwrap().push(LogLine { level: "info".into(), message: message.to_string() });
    }

    fn script_snapshot(&self) -> Vec<ScriptStatus> {
        let list = self.list.lock().unwrap();
        let runtimes = self.runtimes.lock().unwrap();
        let errors = self.errors.lock().unwrap();
        list.iter()
            .map(|a| {
                let st = self.stats.get(&a.id);
                let (status, message) = if runtimes.contains_key(&a.id) {
                    ("ok".into(), None)
                } else if let Some(m) = errors.get(&a.id) {
                    ("error".into(), Some(m.clone()))
                } else {
                    ("none".into(), None)
                };
                ScriptStatus { id: a.id.clone(), status, message, ok: st.ok, fail: st.fail }
            })
            .collect()
    }

    /// Metadata only (no script bodies).
    pub fn list(&self) -> Vec<UserApiInfo> {
        self.list.lock().unwrap().iter().map(|a| UserApiInfo { script: String::new(), ..a.clone() }).collect()
    }

    pub async fn import(&self, script: &str) -> Result<UserApiInfo> {
        let info = self.import_sync(script)?;
        let _ = self.start_id(&info.id).await;
        Ok(UserApiInfo { script: String::new(), ..info })
    }

    fn import_sync(&self, script: &str) -> Result<UserApiInfo> {
        if script.len() > 2 * 1024 * 1024 {
            bail!("脚本超过 2 MiB");
        }
        let meta = parse_script_info(script)?;
        let stored = deflate(script);
        let mut list = self.list.lock().unwrap();
        if let Some(dup) = list.iter().find(|a| a.script == stored) {
            bail!("导入失败，脚本内容与已有的源「{}」相同", dup.meta.name);
        }
        let id = format!("user_api_{}_{}", lx_core::util::now_ms() % 1000, lx_core::util::now_ms());
        let info = UserApiInfo { id, meta, script: stored };
        list.push(info.clone());
        drop(list);
        self.save()?;
        Ok(info)
    }

    pub async fn remove(&self, id: &str) -> Result<()> {
        if self.status.lock().unwrap().active_id.as_deref() == Some(id) {
            self.activate(None).await;
        }
        self.list.lock().unwrap().retain(|a| a.id != id);
        self.runtimes.lock().unwrap().remove(id);
        self.errors.lock().unwrap().remove(id);
        self.stats.remove(id);
        self.save()
    }

    pub fn active(&self) -> Option<Arc<UserApiRuntime>> {
        let id = self.status.lock().unwrap().active_id.clone()?;
        self.runtime_of(&id)
    }

    /// 当前首选源的 `actions` 里带 `musicUrl` 的平台（= 真能给播放链接的平台）。
    /// 搜索合并用它当偏好顺序；空 `Vec` 表示“没源/不知道”，调用方应退回全部平台。
    pub fn supported_sources(&self) -> Vec<String> {
        let Some(rt) = self.active() else { return Vec::new() };
        crate::SOURCES
            .iter()
            .filter(|s| supports_music_url(&rt, s))
            .map(|s| s.to_string())
            .collect()
    }

    pub fn status(&self) -> UserApiStatus {
        let mut s = self.status.lock().unwrap().clone();
        s.scripts = self.script_snapshot();
        let runtimes: Vec<Arc<UserApiRuntime>> = self.runtimes.lock().unwrap().values().cloned().collect();
        if let Some(rt) = self.active() {
            s.alert = rt.update_alert();
        }
        let mut logs = self.logs.lock().unwrap();
        for rt in runtimes {
            let name = rt.meta.name.clone();
            logs.extend(rt.take_logs().into_iter().map(|mut line| {
                line.message = format!("[{name}] {}", line.message);
                line
            }));
        }
        let n = logs.len();
        if n > 200 {
            logs.drain(..n - 200);
        }
        s.logs = logs.clone();
        s
    }

    /// Startup: start the remembered preferred source, then warm every other
    /// imported source into the fallback pool (so `Service::music_url` can turn to
    /// them when the preferred one fails).
    pub async fn restore(&self) {
        let ids: Vec<String> = self.list.lock().unwrap().iter().map(|a| a.id.clone()).collect();
        let primary = pick_primary(self.saved_active().as_deref(), &ids);
        if let Some(ref id) = primary {
            self.activate(Some(id)).await;
        }
        let others: Vec<String> = ids.into_iter().filter(|id| Some(id.as_str()) != primary.as_deref()).collect();
        let futs: Vec<_> = others.iter().map(|id| self.start_id(id)).collect();
        let _ = futures::future::join_all(futs).await;
    }

    /// Starts `id` if needed and remembers it as the preferred source (or clears it).
    /// Other already-loaded scripts stay in the fallback pool.
    pub async fn activate(&self, id: Option<&str>) {
        self.logs.lock().unwrap().clear();
        let _ = std::fs::write(self.dir.join("active"), id.unwrap_or(""));
        let Some(id) = id else {
            *self.status.lock().unwrap() = UserApiStatus { status: "none".into(), ..Default::default() };
            return;
        };
        *self.status.lock().unwrap() = UserApiStatus { active_id: Some(id.into()), status: "loading".into(), ..Default::default() };
        match self.start_id(id).await {
            Ok(rt) => {
                let mut st = self.status.lock().unwrap();
                st.status = "ok".into();
                st.sources = Some(rt.init.clone());
                st.message = None;
                st.active_id = Some(id.into());
            }
            Err(e) => {
                let mut st = self.status.lock().unwrap();
                st.status = "error".into();
                st.message = Some(format!("{e:#}"));
                st.active_id = Some(id.into());
            }
        }
    }

    async fn start_id(&self, id: &str) -> Result<Arc<UserApiRuntime>> {
        if let Some(rt) = self.runtime_of(id) {
            return Ok(rt);
        }
        let info = self.list.lock().unwrap().iter().find(|a| a.id == id).cloned().ok_or_else(|| anyhow!("找不到这个自定义源"))?;
        let script = inflate(&info.script)?;
        match UserApiRuntime::start(script, info.meta, tokio::runtime::Handle::current()).await {
            Ok(rt) => {
                let rt = Arc::new(rt);
                self.runtimes.lock().unwrap().insert(id.to_string(), rt.clone());
                self.errors.lock().unwrap().remove(id);
                Ok(rt)
            }
            Err(e) => {
                self.errors.lock().unwrap().insert(id.to_string(), format!("{e:#}"));
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_restore() {
        let large = "a".repeat(2 * 1024 * 1024 + 1);
        assert!(inflate(&deflate(&large)).is_err());
        assert!(inflate(&large).is_err());
        assert_eq!(inflate(&deflate("ok")).unwrap(), "ok");
    }

    #[test]
    fn score_prefers_reliable_history() {
        assert!(stat_score(&SourceStat { ok: 40, fail: 10 }) > stat_score(&SourceStat { ok: 1, fail: 0 }));
        assert!(stat_score(&SourceStat { ok: 0, fail: 0 }) > stat_score(&SourceStat { ok: 0, fail: 5 }));
        assert!(stat_score(&SourceStat { ok: 9, fail: 1 }) > stat_score(&SourceStat { ok: 2, fail: 2 }));
    }

    #[test]
    fn qualities_walk_down_within_song_and_source() {
        let mut info = MusicInfo::online("kw", "1", "a", "b");
        info.push_quality("320k", None, None);
        info.push_quality("128k", None, None);
        let all: Vec<String> = QUALITY_ORDER.iter().map(|q| q.to_string()).collect();
        assert_eq!(pick_qualities(&info, "flac", &all), vec!["320k", "128k"]);
        assert_eq!(pick_qualities(&info, "320k", &all), vec!["320k", "128k"]);
        assert_eq!(pick_qualities(&info, "128k", &all), vec!["128k"]);
        // A source with only 128k still gets asked for it.
        assert_eq!(pick_qualities(&info, "flac", &["128k".to_string()]), vec!["128k"]);
    }

    #[test]
    fn restore_keeps_user_picked_source() {
        let ids = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        // 用户手动选过 → 就是它，不能每次启动退回列表第一个。
        assert_eq!(pick_primary(Some("c"), &ids).as_deref(), Some("c"));
        // 老数据没写过 active → 退回列表第一个（行为不变）。
        assert_eq!(pick_primary(None, &ids).as_deref(), Some("a"));
        // active 指向已删除的源 → 也不能把首选锁死成不存在的 id。
        assert_eq!(pick_primary(Some("gone"), &ids).as_deref(), Some("a"));
        // 一个源都没有 → None。
        assert_eq!(pick_primary(Some("a"), &[]), None);
    }
}
