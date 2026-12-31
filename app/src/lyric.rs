//! 歌词解析：逐条移植上游 `lib/lyric.ts`。
//!
//! 三件事：
//! ① `parse_lrc`：普通 LRC（一行多时间戳 + `[offset:]`）
//! ② `parse_lx_lyric`：LX 逐字格式 `[mm:ss.xxx]<off,dur>字…`
//! ③ `build`：优先逐字（≥3 行），挂翻译/罗马音（±0.12s），剥掉头尾制作人/“歌名 - 歌手”行，
//!    留 1 个空行当停顿标记；`active_index` 二分找当前行。
//!
//! 纯逻辑无 IO，时间轴用 `f64` 秒（与 `pos_ms` 好相减）。

use lx_core::LyricInfo;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    /// 秒（绝对时间）。
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct LyricLine {
    pub time: f64,
    pub text: String,
    pub words: Option<Vec<Word>>,
    pub trans: Option<String>,
    pub roma: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Built {
    pub lines: Vec<LyricLine>,
    pub has_words: bool,
    pub credits: Vec<String>,
}

fn time_rx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").unwrap())
}
fn offset_rx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\[offset:\s*([+-]?\d+)\]").unwrap())
}
fn credit_rx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{N} .&/·'’()（）_-]{1,16}\s*[：:]\s*\S").unwrap()
    })
}
fn word_rx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<(-?\d+),(\d+)(?:,\d+)?>([^<]*)").unwrap())
}

/// `mm:ss(.xxx)` → 秒。
fn to_sec(m: &str, s: &str, f: Option<&str>) -> f64 {
    let frac = match f {
        Some(f) => {
            let n: f64 = f.parse().unwrap_or(0.0);
            let len = f.chars().count() as i32;
            n / 10f64.powi(len)
        }
        None => 0.0,
    };
    m.parse::<f64>().unwrap_or(0.0) * 60.0 + s.parse::<f64>().unwrap_or(0.0) + frac
}

/// 普通 LRC → 按时间排序的行。支持一行多个时间戳与 `[offset:]`。
pub fn parse_lrc(text: Option<&str>) -> Vec<LyricLine> {
    let Some(text) = text.filter(|t| !t.is_empty()) else { return Vec::new() };
    let offset: f64 = offset_rx()
        .captures(text)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<f64>().ok())
        .unwrap_or(0.0)
        / 1000.0;
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r');
        // 只有紧贴行首的连续时间戳才算（正文中间出现的 `[..]` 不解析）。
        let mut times = Vec::new();
        let mut last = 0usize;
        for caps in time_rx().captures_iter(raw) {
            let m0 = caps.get(0).unwrap();
            if m0.start() != last {
                break;
            }
            let m = caps.get(1).map(|x| x.as_str()).unwrap_or("0");
            let s = caps.get(2).map(|x| x.as_str()).unwrap_or("0");
            let f = caps.get(3).map(|x| x.as_str());
            times.push(to_sec(m, s, f) - offset);
            last = m0.end();
        }
        if times.is_empty() {
            continue;
        }
        let content = raw[last..].trim().to_string();
        for t in times {
            out.push(LyricLine { time: t.max(0.0), text: content.clone(), ..Default::default() });
        }
    }
    out.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// LX 逐字格式 → 行。`[mm:ss.xxx]<偏移ms,时长ms>字<...>字…`（偏移相对行首）。
pub fn parse_lx_lyric(text: Option<&str>) -> Vec<LyricLine> {
    let Some(text) = text.filter(|t| !t.is_empty()) else { return Vec::new() };
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.trim_end_matches('\r');
        let Some(caps) = time_rx().captures(raw) else { continue };
        let m0 = caps.get(0).unwrap();
        if m0.start() != 0 {
            continue;
        }
        let t = to_sec(
            caps.get(1).map(|x| x.as_str()).unwrap_or("0"),
            caps.get(2).map(|x| x.as_str()).unwrap_or("0"),
            caps.get(3).map(|x| x.as_str()),
        );
        let body = &raw[m0.end()..];
        let mut words = Vec::new();
        for w in word_rx().captures_iter(body) {
            let start = t + w.get(1).map(|x| x.as_str()).unwrap_or("0").parse::<f64>().unwrap_or(0.0) / 1000.0;
            let dur = w.get(2).map(|x| x.as_str()).unwrap_or("0").parse::<f64>().unwrap_or(0.0) / 1000.0;
            words.push(Word {
                text: w.get(3).map(|x| x.as_str()).unwrap_or("").to_string(),
                start,
                end: start + dur,
            });
        }
        let text_only = if words.is_empty() {
            // 没有逐字标签：整段当歌词，剥掉任何 `<...>`。
            strip_tags(body).trim().to_string()
        } else {
            words.iter().map(|w| w.text.as_str()).collect::<String>().trim().to_string()
        };
        lines.push(LyricLine {
            time: t,
            text: text_only,
            words: if words.is_empty() { None } else { Some(words) },
            ..Default::default()
        });
    }
    lines.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    lines
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// 挂翻译/罗马音：按时间就近（±0.12s），跳过空行和 `//` 占位。
fn attach(lines: &mut [LyricLine], extra: Vec<LyricLine>, to_trans: bool) {
    if extra.is_empty() {
        return;
    }
    let mut j = 0usize;
    for line in lines.iter_mut() {
        while j < extra.len() && extra[j].time < line.time - 0.12 {
            j += 1;
        }
        if j < extra.len()
            && (extra[j].time - line.time).abs() <= 0.12
            && !extra[j].text.is_empty()
            && extra[j].text != "//"
        {
            if to_trans {
                line.trans = Some(extra[j].text.clone());
            } else {
                line.roma = Some(extra[j].text.clone());
            }
            j += 1;
        }
    }
}

/// 生成展示用的歌词（对应上游 `buildLyric`）。
pub fn build(info: Option<&LyricInfo>) -> Built {
    let Some(info) = info else { return Built::default() };
    let words = parse_lx_lyric(info.lxlyric.as_deref());
    let has_words = words.len() >= 3;
    let mut lines = if has_words { words } else { parse_lrc(Some(info.lyric.as_str())) };
    attach(&mut lines, parse_lrc(info.tlyric.as_deref()), true);
    attach(&mut lines, parse_lrc(info.rlyric.as_deref()), false);

    // 制作人 / 「歌名 - 歌手」这类行挪到 credits（放页脚）。
    // 注意上游 `isCredit(l, i)` 只在**头部扫描**时用 `i === 0` 那条「歌名 - 歌手」规则，
    // 尾部扫描传的是 `-1`（所以尾部的 `xx - yy` 不会被当成标题行剥掉）。
    // 角色行（男：/女：/合唱：/A:/B:）不是署名，不能按 `xx：yy` 收进 credits；
    // 只有真正的制作名单（作词/作曲/编曲…）才算。
    // `xx：yy` 形状里，真正的制作署名才算 credits；对唱角色行（男/女/合唱/A/B…）
    // 要留在正文里（`split_role` 认得出来的就是角色）。
    let has_credit_shape = |l: &LyricLine| -> bool {
        l.text.is_empty()
            || (l.text.chars().count() <= 60
                && credit_rx().is_match(&l.text)
                && split_role(&l.text).is_none())
    };
    let is_head_credit = |l: &LyricLine, i: usize| -> bool {
        has_credit_shape(l) || (i == 0 && l.text.contains(" - "))
    };
    let mut start = 0usize;
    while start < lines.len() && is_head_credit(&lines[start], start) {
        start += 1;
    }
    let mut end = lines.len();
    while end > start && has_credit_shape(&lines[end - 1]) {
        end -= 1;
    }
    let mut credits: Vec<String> = Vec::new();
    for l in lines[..start].iter().chain(lines[end..].iter()) {
        if !l.text.is_empty() && !l.text.contains(" - ") {
            credits.push(l.text.clone());
        }
    }
    let mut lines: Vec<LyricLine> = lines[start..end].to_vec();
    // 连着的空行只留 1 个当「停顿」标记（上游：`lines.filter((l,i)=> l.text || (i>0 && lines[i-1].text))`）。
    let mut kept: Vec<LyricLine> = Vec::with_capacity(lines.len());
    for (i, l) in lines.iter().enumerate() {
        // 非空行一定留；空行只有在「上一行非空」时才留（于是连续空行只剩第一个）。
        let prev_non_empty = i > 0 && !lines[i - 1].text.is_empty();
        if !l.text.is_empty() || prev_non_empty {
            kept.push(l.clone());
        }
    }
    // 「A：」/「男：」这种**只有角色、没有正文**的行，个别歌词会单独占一条时间戳
    //（如「[00:19.429]女：」），直接渲染会在屏幕上留一行空标签。把它的角色并到
    // 下一行正文上（下一行本身没有角色前缀时才并），并沿用下一行的时间。
    let mut merged: Vec<LyricLine> = Vec::with_capacity(kept.len());
    let mut pending_role: Option<String> = None;
    for mut l in kept {
        if let Some((r, body)) = split_role(&l.text) {
            if body.trim().is_empty() {
                // 纯角色行：挂起，等着贴到下一行
                pending_role = Some(r.to_string());
                continue;
            }
            if let Some(pr) = pending_role.take() {
                l.text = format!("{pr}：{body}");
            }
            merged.push(l);
            continue;
        }
        if let Some(pr) = pending_role.take() {
            // 下一行没有冒号（普通歌词）：把挂起的角色补到行首，形成一个「角色：正文」行。
            // 但如果是空行（停顿），角色不该挂到空行上 —— 丢弃。
            if !l.text.trim().is_empty() {
                l.text = format!("{pr}：{}", l.text);
            }
        }
        merged.push(l);
    }
    Built { lines: merged, has_words, credits }
}

/// 对唱/多人演绎里「谁在唱」的角色名（白名单）。
///
/// 只认这些 + 单字母代号（`A:` / `B:` / `A1:`…），其余「xx：yy」一律当成署名留在
/// credits（例如「作词：周杰伦」「录音工程：某人」）—— 用正向白名单而不是排除法，
/// 是因为署名标签太多、还会不断冒出新写法，漏一个就会把署名误画成对唱徽标。
fn is_singer_role(role: &str) -> bool {
    const ROLES: &[&str] = &[
        "男", "女", "男声", "女声", "男女", "合唱", "合", "齐", "齐唱", "对唱", "独唱",
        "主唱", "伴唱", "旁白", "说唱", "念白", "众人", "全体", "所有人", "rap", "RAP", "Rap",
        "男1", "男2", "女1", "女2",
    ];
    if ROLES.iter().any(|r| r.eq_ignore_ascii_case(role)) {
        return true;
    }
    // 常见的英文署名缩写不算角色（OP/SP/ISRC/MV…）
    const NOT_ROLES: &[&str] = &[
        "op", "sp", "isrc", "mv", "cd", "lp", "ep", "dj", "remix", "feat", "ft", "prod",
        "arr", "mix", "mst", "eng", "lyric", "lyrics", "compose", "composer", "producer",
    ];
    if NOT_ROLES.iter().any(|r| r.eq_ignore_ascii_case(role)) {
        return false;
    }
    // 单字母 / 字母+数字代号：A、B、C、A1、B2（只认 1~3 个 ASCII 字母数字）
    let mut it = role.chars();
    matches!((it.next(), it.next(), it.next(), it.next()), (Some(a), None, None, None) if a.is_ascii_alphabetic())
        || (role.len() <= 3
            && role.chars().all(|c| c.is_ascii_alphanumeric())
            && role.chars().any(|c| c.is_ascii_alphabetic()))
}

/// 把「角色：歌词」形式的行拆成 `(角色, 正文)`。
/// 例：`"男："` → `("男", "")`、`"A: xxxx"` → `("A", "xxxx")`、
/// `"男：故事的小黄花"` → `("男", "故事的小黄花")`、`"作词：周杰伦"` → None（署名不是演唱角色）。
/// 不是角色行（没有冒号 / 冒号在太后面 / 署名标签）返回 `None`。
pub fn split_role(text: &str) -> Option<(&str, &str)> {
    let idx = text.find(|c| c == '：' || c == ':')?;
    let sep = text[idx..].chars().next()?;
    let role = text[..idx].trim();
    let rest = text[idx + sep.len_utf8()..].trim_start();
    if role.is_empty() || role.chars().count() > 8 || !rest.is_empty() && role.contains(' ') {
        return None;
    }
    if !is_singer_role(role) {
        return None;
    }
    Some((role, rest))
}

/// 歌词偏移的合法范围（±5 秒足够对齐任何音轨，再大就是用户在乱点了）。
pub const LYRIC_OFFSET_MAX_MS: i32 = 5_000;

/// 把偏移夹到合法范围（步进 10ms，避免连点堆出 `+0.503s` 这种碎值）。
pub fn clamp_offset(ms: i32) -> i32 {
    let clamped = ms.clamp(-LYRIC_OFFSET_MAX_MS, LYRIC_OFFSET_MAX_MS);
    (clamped / 10) * 10
}

/// 当前播放到第几行（秒）。返回 `None` 表示还没到第一行。
pub fn active_index(lines: &[LyricLine], t: f64) -> Option<usize> {
    active_index_shifted(lines, t, 0)
}

/// 带用户微调偏移的当前行。
///
/// `offset_ms > 0` 表示「歌词提前出现」（早 offset 毫秒就切到下一行）——
/// 所以比较时用的是 `t + offset`（与 `parse_lrc` 里 `[offset:+500]` 把行时间
/// 减去 0.5s 是同一件事）。界面上的「−0.5s」= 让歌词晚 0.5 秒出现。
pub fn active_index_shifted(lines: &[LyricLine], t: f64, offset_ms: i32) -> Option<usize> {
    let t = t + offset_ms as f64 / 1000.0;
    let mut lo = 0i64;
    let mut hi = lines.len() as i64 - 1;
    let mut ans: Option<usize> = None;
    while lo <= hi {
        let mid = ((lo + hi) >> 1) as usize;
        if lines[mid].time <= t + 0.05 {
            ans = Some(mid);
            lo = mid as i64 + 1;
        } else {
            hi = mid as i64 - 1;
        }
    }
    ans
}

/// 歌词面板的**布局缓存**：角色标签 + 每行高度 + 前缀和。
///
/// 为什么需要它：面板每 250ms 跟着播放进度重绘一次，而以前每次都在
/// `render_lyric_panel` 里现算 —— 对全部 N 行做 `split_role`（字符串查找 +
/// 角色判定）再逐行 `estimate_lines`（按字宽估折行）。一首 70 行的歌词
/// 每帧就是 70 次角色解析 + 上百次字宽估算，播放时白烧 CPU。
///
/// 这些值只跟「歌词内容 + 面板宽度/字号」有关，跟播放进度无关，
/// 所以缓存到字段里、只在歌词或尺寸变化时重算。
pub struct Layout {
    /// 每行的角色标签（`None` = 无角色）。
    pub roles: Vec<Option<String>>,
    /// 每行高度（px）。
    pub heights: Vec<f32>,
    /// 每行顶部的 y 前缀和（`tops[i]` = 前 i 行的总高）。
    pub tops: Vec<f32>,
    /// 全部行总高。
    pub total: f32,
    /// 缓存键：歌词行数 + 面板宽度 + 字号（任一变了就要重算）。
    pub key: (usize, u32, u32),
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            roles: Vec::new(),
            heights: Vec::new(),
            tops: Vec::new(),
            total: 0.0,
            key: (0, 0, 0),
        }
    }
}

/// Only visible style transitions require a lyric repaint. Word timing uses
/// the same absolute playback time as the highlighter, including reverse seeks.
pub fn highlight_changed(lines: &[LyricLine], from: f64, to: f64, offset: i32) -> bool {
    let active = active_index_shifted(lines, to, offset);
    if active != active_index_shifted(lines, from, offset) {
        return true;
    }
    let Some(words) = active.and_then(|i| lines[i].words.as_ref()) else {
        return false;
    };
    words.iter().any(|w| {
        let state = |t: f64| {
            if t >= w.end.max(w.start) { 2 } else if t > w.start { 1 } else { 0 }
        };
        state(from) != state(to)
    })
}

impl Layout {
    /// 命中缓存就原样返回；否则按当前歌词与尺寸重算并写回。
    ///
    /// `height_of` 由调用方传入（它依赖 `lyric_row_height` 里更外层的
    /// 排版常量），这里只负责「什么时候重算」这个判断。
    pub fn ensure(
        &mut self,
        lines: &[LyricLine],
        inner_w: f32,
        font: f32,
        mut height_of: impl FnMut(&LyricLine, bool) -> f32,
    ) {
        let key = (lines.len(), inner_w.to_bits(), font.to_bits());
        if self.key == key && self.roles.len() == lines.len() {
            return;
        }
        self.roles.clear();
        self.heights.clear();
        self.tops.clear();
        self.total = 0.0;
        self.roles.reserve(lines.len());
        self.heights.reserve(lines.len());
        self.tops.reserve(lines.len());
        let mut total = 0.0_f32;
        for line in lines {
            let role = split_role(&line.text).map(|(r, _)| r.to_string());
            self.tops.push(total);
            let hh = height_of(line, role.is_some());
            self.heights.push(hh);
            self.roles.push(role);
            total += hh;
        }
        self.total = total;
        self.key = key;
    }

    /// Keep one viewport of overscan above and below the visible lyrics.
    pub fn visible(&self, offset: f32, height: f32) -> std::ops::Range<usize> {
        let start = self.tops.partition_point(|&top| top <= offset - height).saturating_sub(1);
        let end = self.tops.partition_point(|&top| top < offset + 2.0 * height);
        start..end.max(start)
    }

    pub fn top(&self, index: usize) -> f32 {
        self.tops.get(index).copied().unwrap_or(self.total)
    }

    /// 第 i 行的中心 y（自动滚动定位用）。
    pub fn center_of(&self, i: usize) -> Option<f32> {
        Some(self.tops.get(i)? + self.heights.get(i)? / 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(lyric: &str) -> LyricInfo {
        LyricInfo {
            lyric: lyric.to_string(),
            tlyric: None,
            rlyric: None,
            lxlyric: None,
        }
    }

    #[test]
    fn parse_lrc_multiple_timestamps_and_offset() {
        let src = "[offset:500]\n[00:01.00][00:05.00]副歌\n[00:02.5]主歌\n[ti:标题]\n";
        let lines = parse_lrc(Some(src));
        // offset 0.5s：1.0-0.5=0.5，5-0.5=4.5，2.5-0.5=2.0
        let got: Vec<(f64, &str)> = lines.iter().map(|l| (l.time, l.text.as_str())).collect();
        assert_eq!(got, vec![(0.5, "副歌"), (2.0, "主歌"), (4.5, "副歌")]);
    }

    #[test]
    fn parse_lrc_ignores_non_leading_brackets() {
        // 正文里的 `[xx]` 不当时间戳（上游 `m.index !== last` 的语义）
        let lines = parse_lrc(Some("[00:01.00]正文 [00:02.00] 不是时间戳\n"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "正文 [00:02.00] 不是时间戳");
    }

    #[test]
    fn parse_lx_lyric_words_are_absolute_times() {
        let src = "[00:10.00]<0,500>你<500,300>好\n[00:20.00]<0,1000>再见";
        let lines = parse_lx_lyric(Some(src));
        assert_eq!(lines.len(), 2);
        let w = lines[0].words.as_ref().unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].text, "你");
        assert!((w[0].start - 10.0).abs() < 1e-9);
        assert!((w[1].start - 10.5).abs() < 1e-9);
        assert!((w[1].end - 10.8).abs() < 1e-9);
        assert_eq!(lines[0].text, "你好");
        assert!((lines[1].time - 20.0).abs() < 1e-9);
    }

    #[test]
    fn build_prefers_word_lyric_when_3plus_lines() {
        let mut i = info("[00:01.00]普通");
        i.lxlyric = Some(
            "[00:01.00]<0,100>逐<100,100>字\n[00:02.00]<0,100>二\n[00:03.00]<0,100>三".to_string(),
        );
        let b = build(Some(&i));
        assert!(b.has_words, "≥3 行逐字应优先");
        assert_eq!(b.lines.len(), 3);
        assert!(b.lines[0].words.is_some());
        // 逐字行不足 3 行则退回普通 LRC
        let mut i2 = info("[00:01.00]普通");
        i2.lxlyric = Some("[00:01.00]<0,100>逐<100,100>字".to_string());
        let b2 = build(Some(&i2));
        assert!(!b2.has_words);
        assert_eq!(b2.lines[0].text, "普通");
    }

    #[test]
    fn build_attaches_trans_and_roma_by_time_tolerance() {
        let mut i = info("[00:01.00]hello\n[00:05.00]world\n");
        i.tlyric = Some("[00:01.05]你好\n[00:05.20]世界\n".to_string()); // 第二行差 0.2s 超出 0.12
        i.rlyric = Some("[00:01.00]//\n[00:05.00]wa-rudo\n".to_string()); // "//" 占位不挂
        let b = build(Some(&i));
        assert_eq!(b.lines[0].trans.as_deref(), Some("你好"));
        assert_eq!(b.lines[0].roma, None, "`//` 占位不该挂上去");
        assert_eq!(b.lines[1].trans, None, "差 0.12s 以上不挂");
        assert_eq!(b.lines[1].roma.as_deref(), Some("wa-rudo"));
    }

    #[test]
    fn build_peels_credits_and_title_line() {
        // 真实 LRC 里制作人行也带时间戳（否则 parse_lrc 直接丢掉它们，
        // 上游 `buildLyric` 的 credits 逻辑就是在带时间戳的行里挑出来的）。
        let src = "[00:00.00]晴天 - 周杰伦\n[00:00.50]作词：周杰伦\n[00:01.00]第一句\n[00:02.00]第二句\n[00:09.00]录音工程：某人\n";
        let b = build(Some(&info(src)));
        let texts: Vec<&str> = b.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["第一句", "第二句"], "头尾的制作人/标题行应被剥掉: {texts:?}");
        assert!(b.credits.iter().any(|c| c.contains("作词")), "credits 里应有作词: {:?}", b.credits);
        assert!(b.credits.iter().any(|c| c.contains("录音工程")), "credits: {:?}", b.credits);
        assert!(
            !b.credits.iter().any(|c| c.contains(" - ")),
            "`歌名 - 歌手` 标题行不进 credits：{:?}",
            b.credits
        );
    }

    #[test]
    fn build_collapses_blank_lines_to_single_pause_marker() {
        let src = "[00:01.00]a\n[00:02.00]\n[00:03.00]\n[00:04.00]b\n";
        let b = build(Some(&info(src)));
        let texts: Vec<&str> = b.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["a", "", "b"], "连续空行只留 1 个");
    }

    #[test]
    fn active_index_binary_search_matches_upstream() {
        let lines = parse_lrc(Some("[00:01.00]a\n[00:03.00]b\n[00:05.00]c\n"));
        assert_eq!(active_index(&lines, 0.5), None, "还没到第一行");
        assert_eq!(active_index(&lines, 1.0), Some(0));
        assert_eq!(active_index(&lines, 2.9), Some(0), "b 在 3.0，2.9+0.05 还不到");
        assert_eq!(active_index(&lines, 3.0), Some(1));
        assert_eq!(active_index(&lines, 99.0), Some(2));
        assert_eq!(active_index(&lines, 0.96), Some(0), "+0.05s 容差：1.0 的行在 0.96 就算到了");
        assert_eq!(active_index(&lines, 2.94), Some(0), "3.0 的行要到 2.95 之后才切");
    }

    #[test]
    fn positive_offset_advances_the_lyric() {
        let lines = parse_lrc(Some("[00:01.00]a\n[00:03.00]b\n"));
        // 正偏移 = 歌词提前：0.6s 时已算到第一行（原本要 1.0）
        assert_eq!(active_index_shifted(&lines, 0.6, 500), Some(0));
        assert_eq!(active_index_shifted(&lines, 0.6, 0), None);
        // 第二行同理：2.6 + 0.5 → 3.1 已过 3.0
        assert_eq!(active_index_shifted(&lines, 2.6, 500), Some(1));
        assert_eq!(active_index_shifted(&lines, 2.6, 0), Some(0));
    }

    #[test]
    fn negative_offset_delays_the_lyric() {
        let lines = parse_lrc(Some("[00:01.00]a\n[00:03.00]b\n"));
        // 负偏移 = 歌词整体滞后：1.2s 时还卡在「未到第一行」（要等到 1.5）
        assert_eq!(active_index_shifted(&lines, 1.2, -500), None);
        assert_eq!(active_index_shifted(&lines, 1.6, -500), Some(0));
        assert_eq!(active_index_shifted(&lines, 3.4, -500), Some(0), "3.5 才到第二行");
        assert_eq!(active_index_shifted(&lines, 3.6, -500), Some(1));
    }

    #[test]
    fn offset_zero_matches_the_plain_reader() {
        let lines = parse_lrc(Some("[00:01.00]a\n[00:03.00]b\n[00:05.00]c\n"));
        for t in [0.0, 0.5, 1.0, 2.0, 2.95, 3.0, 4.5, 99.0] {
            assert_eq!(active_index_shifted(&lines, t, 0), active_index(&lines, t), "t={t}");
        }
    }

    #[test]
    fn clamp_offset_bounds_and_snaps_to_10ms() {
        assert_eq!(clamp_offset(0), 0);
        assert_eq!(clamp_offset(500), 500);
        assert_eq!(clamp_offset(-500), -500);
        // 越界夹回±5s
        assert_eq!(clamp_offset(99_000), LYRIC_OFFSET_MAX_MS);
        assert_eq!(clamp_offset(-99_000), -LYRIC_OFFSET_MAX_MS);
        // 非 10ms 倍数的碎值吸附（连点/存档手改都不会出现 +0.503s）
        assert_eq!(clamp_offset(507), 500);
        assert_eq!(clamp_offset(-507), -500);
        assert_eq!(clamp_offset(4), 0);
        assert_eq!(clamp_offset(-9), 0);
    }

    #[test]
    fn build_handles_no_info_and_empty() {
        assert!(build(None).lines.is_empty());
        let b = build(Some(&info("")));
        assert!(b.lines.is_empty());
        assert!(!b.has_words);
    }
}

#[cfg(test)]
mod split_role_tests {
    use super::split_role;

    #[test]
    fn split_role_handles_singer_and_credit_lines() {
        assert_eq!(split_role("男：故事的小黄花"), Some(("男", "故事的小黄花")));
        assert_eq!(split_role("合唱: 一起唱"), Some(("合唱", "一起唱")));
        assert_eq!(split_role("A: hello"), Some(("A", "hello")));
        assert_eq!(split_role("B：world"), Some(("B", "world")));
        // 制作名单不是对唱角色
        assert_eq!(split_role("作词：周杰伦"), None);
        assert_eq!(split_role("编曲：林迈可"), None);
        assert_eq!(split_role("OP：某某音乐"), None);
        assert_eq!(split_role("女："), Some(("女", "")));
        assert_eq!(split_role("没有冒号的一行"), None);
        // 冒号在很后面（长句子带时间/说明）不算角色
        assert_eq!(split_role("这一句话非常非常长：不应该拆"), None);
        // 角色里带空格（英文名）不拆
        assert_eq!(split_role("Some Guy: hello"), None);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::{Layout, LyricLine, Word, highlight_changed, parse_lrc};

    fn line(text: &str) -> LyricLine {
        LyricLine { time: 0.0, text: text.into(), ..Default::default() }
    }

    /// 缓存命中时不重算（否则每帧还是白算一遍，等于没缓存）。
    #[test]
    fn layout_reuses_cached_values() {
        let lines = vec![line("男：故事的小黄花"), line("一个人窝在摇椅里乘凉")];
        let mut lyt = Layout::default();
        let mut calls = 0usize;
        let mut h = |l: &LyricLine, role: bool| {
            calls += 1;
            (if role { 60.0 } else { 44.0 }) + if l.text.len() > 8 { 10.0 } else { 0.0 }
        };
        lyt.ensure(&lines, 300.0, 14.0, &mut h);
        assert_eq!(calls, 2, "首次应逐行算一次");
        assert_eq!(lyt.roles[0].as_deref(), Some("男"));
        assert!(lyt.roles[1].is_none());
        assert_eq!(lyt.tops, vec![0.0, lyt.heights[0]]);
        assert_eq!(lyt.total, lyt.heights[0] + lyt.heights[1]);

        // 同一份歌词、同样的宽度/字号 → 命中缓存，一行都不重算
        let mut calls2 = 0usize;
        let mut h2 = |_: &LyricLine, _: bool| {
            calls2 += 1;
            44.0
        };
        lyt.ensure(&lines, 300.0, 14.0, &mut h2);
        assert_eq!(calls2, 0, "缓存命中不该重算（每帧 70 行白算就是这个 bug）");

        // 宽度变了（窗口缩放）→ 必须重算
        let mut calls3 = 0usize;
        let mut h3 = |_: &LyricLine, _: bool| {
            calls3 += 1;
            44.0
        };
        lyt.ensure(&lines, 380.0, 14.0, &mut h3);
        assert_eq!(calls3, 2, "宽度变了要重算行高");

        // 歌词换了（行数变了）→ 重算；角色也重判
        let lines2 = vec![line("A: hello"), line("A: world"), line("A: again")];
        let mut lyt2 = Layout::default();
        lyt2.ensure(&lines2, 300.0, 14.0, |_, _| 44.0);
        assert_eq!(lyt2.roles.len(), 3);
        assert_eq!(lyt2.roles[0].as_deref(), Some("A"));
        assert_eq!(lyt2.total, 132.0);
    }

    /// 第 i 行中心 = 前缀和 + 半行高（自动滚动靠它定位）。
    #[test]
    fn layout_center_of_matches_prefix_sums() {
        let lines = vec![line("a"), line("b"), line("c")];
        let mut lyt = Layout::default();
        lyt.ensure(&lines, 300.0, 14.0, |_, _| 50.0);
        assert_eq!(lyt.center_of(0), Some(25.0));
        assert_eq!(lyt.center_of(1), Some(75.0));
        assert_eq!(lyt.center_of(2), Some(125.0));
        assert_eq!(lyt.center_of(3), None, "越界返回 None 而不是 panic");
    }

    #[test]
    fn highlight_only_changes_at_line_or_word_boundaries() {
        let mut lines = parse_lrc(Some("[00:00.00]one\n[00:03.00]two"));
        assert!(!highlight_changed(&lines, 0.1, 2.0, 0));
        assert!(highlight_changed(&lines, 2.0, 2.6, 500));
        lines[0].words = Some(vec![Word { text: "one".into(), start: 1.0, end: 2.0 }]);
        assert!(highlight_changed(&lines, 1.0, 1.1, 0));
        assert!(!highlight_changed(&lines, 1.1, 1.8, 0));
        assert!(highlight_changed(&lines, 2.0, 1.9, 0));
    }

    #[test]
    fn virtual_rows_preserve_total_and_cover_viewport() {
        let mut layout = Layout::default();
        layout.ensure(&vec![line("x"); 200], 300., 14., |_, _| 50.);
        let range = layout.visible(5000., 500.);
        assert_eq!(range, 90..120);
        assert_eq!(layout.top(200), 10000.);
        assert_eq!(layout.visible(-100., 500.).start, 0);
        assert_eq!(layout.visible(9800., 500.).end, 200);
        assert!(Layout::default().visible(0., 100.).is_empty());
    }
}
