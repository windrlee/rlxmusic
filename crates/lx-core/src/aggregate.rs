//! 多平台搜索结果合并 —— 逐条对应上游 `lib/aggregate.ts`。
//!
//! 这里只有**纯逻辑**（无网络、无 IO），所以能直接单测；并发 fan-out 在
//! `lx-service::aggregate` 里。平台“能不能播”的历史健康度也用同一套类型，
//! 由 `lx-service` 落到 `store`（键名沿用上游 `lx.platformHealth`）。

use crate::models::MusicInfo;
use std::collections::{BTreeMap, HashSet};

/// 在线平台（顺序与 `lx-service::SOURCES` 一致）。
pub const SOURCES: [&str; 5] = ["kw", "kg", "tx", "wy", "mg"];

/// 默认“最可能播得动”的优先级。区域封锁因人而异（上游注释：同一个网络下
/// 广东这边 kw 全被拒而 tx 能出），所以这个顺序只是**没有历史数据时**的起点。
pub const PREFERRED: [&str; 5] = ["kw", "wy", "kg", "mg", "tx"];

// ---------------------------------------------------------------------------
// 平台健康度（上游 `notePlayable` / `healthScore` / `playableSources`）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Health {
    #[serde(default)]
    pub ok: u32,
    #[serde(default)]
    pub fail: u32,
}

impl Health {
    /// 记一次成功/失败。计数到 20 就折半，让“修好了的平台”能爬回来。
    pub fn note(&mut self, ok: bool) {
        if self.ok + self.fail >= 20 {
            self.ok /= 2;
            self.fail /= 2;
        }
        if ok {
            self.ok += 1;
        } else {
            self.fail += 1;
        }
    }

    /// 拉普拉斯平滑后的成功率：没有数据时是 0.5。
    pub fn score(&self) -> f64 {
        let n = (self.ok + self.fail) as f64;
        (self.ok as f64 + 1.0) / (n + 2.0)
    }
}

/// 平台 → 健康度。JSON 形状与上游 localStorage 一致：`{"kw":{"ok":3,"fail":1}}`。
pub type HealthMap = BTreeMap<String, Health>;

/// 把 `available`（当前自定义源真正支持的平台）排成“先试谁”。
///
/// `available` 为空时退化成全部 `SOURCES`；默认顺序是 `PREFERRED` 里出现过的，
/// 之后才是剩下的。排序**稳定**：没有历史数据时默认顺序原样保留。
pub fn order_sources(available: &[String], health: &HealthMap) -> Vec<String> {
    let have: Vec<String> = if available.is_empty() {
        SOURCES.iter().map(|s| s.to_string()).collect()
    } else {
        available.to_vec()
    };
    let mut base: Vec<String> = PREFERRED
        .iter()
        .filter(|s| have.iter().any(|h| h == *s))
        .map(|s| s.to_string())
        .chain(have.iter().filter(|h| !PREFERRED.contains(&h.as_str())).cloned())
        .collect();
    base.sort_by(|a, b| {
        let (sa, sb) = (score_of(health, b), score_of(health, a)); // 分数高的在前
        sa.total_cmp(&sb)
    });
    base
}

fn score_of(health: &HealthMap, source: &str) -> f64 {
    health.get(source).map(Health::score).unwrap_or(0.5)
}

/// 平台在偏好顺序里的位置（越小越先播）；`local` 永远第一。
pub fn source_rank(source: &str, prefer: &[String]) -> i32 {
    if source == "local" {
        return -1;
    }
    match prefer.iter().position(|p| p == source) {
        Some(i) => i as i32,
        None => match SOURCES.iter().position(|s| *s == source) {
            Some(i) => 100 + i as i32,
            None => 200,
        },
    }
}

// ---------------------------------------------------------------------------
// 同一录音的判定
// ---------------------------------------------------------------------------

/// 归一化：小写 + 去掉空白与常见标点。**括号内容保留** ——「富士山下 (DJ 阿树版)」
/// 是另一个录音，拿它顶替原版比不播更糟。
pub fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !is_strip(*c))
        .collect::<String>()
        .to_lowercase()
}

fn is_strip(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '·' | '・'
                | '-'
                | '_'
                | '/'
                | '.'
                | ','
                | '，'
                | '。'
                | '!'
                | '！'
                | '?'
                | '？'
                | '\''
                | '"'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
        )
}

/// `"04:29"` → 269 秒。空/无法解析一律 0（= 未知，与上游 `parseInterval` 一致）。
pub fn parse_interval(i: Option<&str>) -> u32 {
    let Some(i) = i.filter(|s| !s.is_empty()) else { return 0 };
    i.split(':')
        .fold(0u32, |acc, p| acc.saturating_mul(60).saturating_add(p.trim().parse().unwrap_or(0)))
}

/// 歌名 + 歌手的归一键。
pub fn song_key(s: &MusicInfo) -> String {
    song_key_of(&s.name, &s.singer)
}

/// 同一个键，但只给名字/歌手字符串（UI 侧只有 JSON 字段时用）。
pub fn song_key_of(name: &str, singer: &str) -> String {
    format!("{}\t{}", norm(name), norm(singer))
}

/// 同名同歌手，且（两边都知道长度时）时长相差 ≤ 5 秒。
pub fn same_recording(a: &MusicInfo, b: &MusicInfo) -> bool {
    if song_key(a) != song_key(b) {
        return false;
    }
    let (da, db) = (parse_interval(a.interval.as_deref()), parse_interval(b.interval.as_deref()));
    da == 0 || db == 0 || da.abs_diff(db) <= 5
}

// ---------------------------------------------------------------------------
// 合并
// ---------------------------------------------------------------------------

fn interleave<T: Clone>(lists: &[Vec<T>]) -> Vec<T> {
    let max = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..max {
        for list in lists {
            if let Some(item) = list.get(i) {
                out.push(item.clone());
            }
        }
    }
    out
}

fn quality_count(s: &MusicInfo) -> usize {
    s.meta.qualitys.len()
}

/// 同平台内，音质档位多的优先。
fn better(a: &MusicInfo, b: &MusicInfo, prefer: &[String]) -> bool {
    let (ra, rb) = (source_rank(&a.source, prefer), source_rank(&b.source, prefer));
    if ra != rb {
        return ra < rb;
    }
    quality_count(a) > quality_count(b)
}

fn ordered<'a>(list: &'a [MusicInfo], prefer: &[String]) -> Vec<&'a MusicInfo> {
    let mut idx: Vec<usize> = (0..list.len()).collect();
    idx.sort_by_key(|&i| source_rank(&list[i].source, prefer)); // 稳定排序
    idx.into_iter().map(|i| &list[i]).collect()
}

/// `list` 按“最可能播得动”重排（上游 `byPlayable`）。
pub fn by_playable(list: &[MusicInfo], prefer: &[String]) -> Vec<MusicInfo> {
    ordered(list, prefer).into_iter().cloned().collect()
}

/// 给 `song` 挑备用副本：同一录音、每个平台最多一份、按可播性排序、最多 4 个。
/// 返回的副本自身带 `alts: None`（避免嵌套爆炸）。
pub fn pick_alts(song: &MusicInfo, candidates: &[MusicInfo], prefer: &[String]) -> Vec<MusicInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(song.id.clone());
    let mut platforms: HashSet<String> = HashSet::new();
    let mut out: Vec<MusicInfo> = Vec::new();
    for c in ordered(candidates, prefer) {
        if seen.contains(&c.id) || platforms.contains(&c.source) || !same_recording(song, c) {
            continue;
        }
        seen.insert(c.id.clone());
        platforms.insert(c.source.clone());
        out.push(MusicInfo { alts: None, ..c.clone() });
    }
    out.truncate(4);
    out
}

/// 保留一个、把另一个（连同它已有的 alts）并进备用列表。
fn with_alts(mut keep: MusicInfo, drop: MusicInfo, prefer: &[String]) -> MusicInfo {
    let mut candidates: Vec<MusicInfo> = Vec::new();
    candidates.push(drop.clone());
    candidates.extend(drop.alts.clone().unwrap_or_default());
    candidates.extend(keep.alts.clone().unwrap_or_default());
    let extra = pick_alts(&keep, &candidates, prefer);
    keep.alts = (!extra.is_empty()).then_some(extra);
    keep
}

/// 每个录音只留一份：优先能播的平台，其余同录音副本塞进 `alts`。
///
/// 交错合并各平台列表（上游 `interleave`），遇到同录音就比较并合并，
/// **位置保持在第一次出现处**（这样点第 N 行的行为与旧前端一致）。
pub fn merge_songs(lists: &[Vec<MusicInfo>], prefer: &[String]) -> Vec<MusicInfo> {
    let mut merged: Vec<MusicInfo> = Vec::new();
    for s in interleave(lists) {
        match merged.iter().position(|m| same_recording(m, &s)) {
            None => merged.push(s),
            Some(i) => {
                let old = merged.remove(i);
                let new = if better(&s, &old, prefer) {
                    with_alts(s, old, prefer)
                } else {
                    with_alts(old, s, prefer)
                };
                merged.insert(i, new);
            }
        }
    }
    merged
}

/// 多平台的字符串列表（联想词/热搜）交错去重。
pub fn unique_strings(lists: &[Vec<String>]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for s in interleave(lists) {
        let k = s.trim().to_string();
        if k.is_empty() || !seen.insert(k.clone()) {
            continue;
        }
        out.push(k);
    }
    out
}

/// 默认偏好顺序（当调用方没有健康度/能力信息时）。
pub fn default_prefer() -> Vec<String> {
    PREFERRED.iter().map(|s| s.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MusicMeta;

    fn song(source: &str, id: &str, name: &str, singer: &str, interval: Option<&str>) -> MusicInfo {
        MusicInfo {
            id: format!("{source}_{id}"),
            name: name.into(),
            singer: singer.into(),
            source: source.into(),
            interval: interval.map(|s| s.to_string()),
            meta: MusicMeta { song_id: id.into(), ..Default::default() },
            alts: None,
        }
    }

    #[test]
    fn interval_parses_like_upstream() {
        assert_eq!(parse_interval(Some("04:29")), 269);
        assert_eq!(parse_interval(Some("1:02:03")), 3723);
        assert_eq!(parse_interval(None), 0);
        assert_eq!(parse_interval(Some("")), 0);
        assert_eq!(parse_interval(Some("abc")), 0);
    }

    #[test]
    fn norm_keeps_bracketed_versions_apart() {
        assert_eq!(norm("富士山下"), norm("富士山下 "));
        assert_eq!(norm("Hello, World!"), "helloworld");
        assert_ne!(norm("富士山下"), norm("富士山下 (DJ 阿树版)"));
        assert_eq!(norm("周杰伦·晴天"), norm("周杰伦晴天"));
    }

    #[test]
    fn same_recording_allows_five_seconds() {
        let a = song("kw", "1", "晴天", "周杰伦", Some("04:29"));
        let b = song("tx", "2", "晴天", "周杰伦", Some("04:32"));
        let c = song("tx", "3", "晴天", "周杰伦", Some("04:40"));
        let d = song("tx", "4", "晴天", "周杰伦", None);
        assert!(same_recording(&a, &b), "4:29 与 4:32 应视为同录音");
        assert!(!same_recording(&a, &c), "4:29 与 4:40 时长差 11s 应分开");
        assert!(same_recording(&a, &d), "长度未知时不判不同");
        assert!(!same_recording(&a, &song("tx", "5", "晴天 (Live)", "周杰伦", Some("04:29"))));
    }

    #[test]
    fn merge_keeps_one_copy_and_collects_alts() {
        let prefer = default_prefer();
        let kw = vec![song("kw", "1", "晴天", "周杰伦", Some("04:29"))];
        let tx = vec![song("tx", "2", "晴天", "周杰伦", Some("04:31"))];
        let wy = vec![song("wy", "3", "晴天", "周杰伦", Some("04:29"))];
        let mg = vec![song("mg", "4", "晴天", "周杰伦", Some("04:28"))];
        let kg = vec![song("kg", "5", "晴天", "周杰伦", Some("04:30"))];
        let merged = merge_songs(&[kw, tx, wy, mg, kg], &prefer);

        assert_eq!(merged.len(), 1, "五个平台的同一首应合成一条");
        let only = &merged[0];
        assert_eq!(only.source, "kw", "默认偏好里 kw 最前");
        let alts = only.alts.as_ref().expect("应当带上备用副本");
        assert_eq!(alts.len(), 4, "最多 4 个备用");
        // 每个平台最多一份，且不带自己
        let sources: Vec<&str> = alts.iter().map(|a| a.source.as_str()).collect();
        assert!(!sources.contains(&"kw"));
        assert_eq!(
            sources.iter().collect::<HashSet<_>>().len(),
            sources.len(),
            "备用不能重复平台：{sources:?}"
        );
        assert!(alts.iter().all(|a| a.alts.is_none()), "备用不该再嵌套 alts");
    }

    #[test]
    fn merge_prefers_playable_platform_position() {
        let prefer = vec!["tx".to_string(), "kw".to_string()];
        let kw = vec![song("kw", "1", "晴天", "周杰伦", Some("04:29"))];
        let tx = vec![song("tx", "2", "晴天", "周杰伦", Some("04:29"))];
        let merged = merge_songs(&[kw, tx], &prefer);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, "tx", "偏好表里 tx 在前，保留 tx 那份");
    }

    #[test]
    fn merge_interleaves_platform_order() {
        let prefer = default_prefer();
        let kw = vec![
            song("kw", "1", "A", "x", None),
            song("kw", "2", "B", "x", None),
        ];
        let tx = vec![song("tx", "3", "C", "x", None)];
        let merged = merge_songs(&[kw, tx], &prefer);
        // interleave: A(kw), C(tx), B(kw)
        assert_eq!(merged.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["A", "C", "B"]);
    }

    #[test]
    fn unique_strings_dedupes_and_interleaves() {
        let got = unique_strings(&[
            vec!["晴天".into(), " 稻香 ".into()],
            vec!["晴天".into(), "夜曲".into()],
        ]);
        assert_eq!(got, ["晴天", "稻香", "夜曲"]);
    }

    #[test]
    fn health_order_prefers_working_platforms() {
        let avail = SOURCES.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut health = HealthMap::new();
        health.insert("mg".into(), Health { ok: 10, fail: 0 });
        let ordered = order_sources(&avail, &health);
        assert_eq!(ordered[0], "mg", "成功率最高的排第一");

        let empty = HealthMap::new();
        assert_eq!(
            order_sources(&avail, &empty),
            default_prefer(),
            "没有历史数据时用默认偏好顺序"
        );

        // 能力列表只给两个平台时，不该出现别的平台
        let only_kw_kg = vec!["kw".to_string(), "kg".to_string()];
        let got = order_sources(&only_kw_kg, &empty);
        assert_eq!(got, ["kw", "kg"]);
    }

    #[test]
    fn health_decays_and_counts() {
        let mut h = Health { ok: 12, fail: 8 };
        assert_eq!(h.score(), 0.5909090909090909);
        h.note(true); // 20 → 折半 → 6/4 → 再 +1
        assert_eq!(h, Health { ok: 7, fail: 4 });
    }

    #[test]
    fn alts_survive_serde_roundtrip() {
        let main = song("kw", "1", "晴天", "周杰伦", Some("04:29"));
        let alt = song("tx", "2", "晴天", "周杰伦", Some("04:31"));
        let with = MusicInfo { alts: Some(vec![alt]), ..main };
        let json = serde_json::to_value(&with).unwrap();
        assert_eq!(json["alts"].as_array().unwrap().len(), 1);
        let back: MusicInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back.alts.as_ref().unwrap().len(), 1);

        let bare = song("kw", "1", "晴天", "周杰伦", Some("04:29"));
        let json = serde_json::to_value(&bare).unwrap();
        assert!(json.get("alts").is_none(), "没有备用时不该出现 alts 字段");
    }
}
