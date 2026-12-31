//! 本地音乐视图的**纯逻辑**：筛选（name/singer/album 模糊匹配）+ 目录列表的小工具。
//!
//! 为什么抽出来：`localDirs/localScan` 的数据形态是后端定的（`Vec<String>` + `MusicInfo[]`），
//! 而「筛选框里输入什么能匹配到哪几首」「目录路径怎么显示短一点」是纯字符串运算，
//! 可以用单测钉住，不必开真窗口。

/// 一首本地歌的筛选字段（只取用得到的三个）。
#[derive(Clone, Debug, Default)]
pub struct Haystack {
    pub name: String,
    pub singer: String,
    pub album: String,
}

/// 大小写不敏感的子串匹配（`q` 为空 → 全部命中）。
///
/// 三个字段拼在一起找：这样「周杰伦 晴天」这种「歌手 + 空格 + 歌名」的输入也能命中，
/// 与上游 `Local.vue` 的筛选框行为一致（它也是 name+singer+albumName 一起找）。
pub fn matches(h: &Haystack, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {} {}", h.name, h.singer, h.album).to_lowercase();
    // 「周杰伦 晴天」这种带空格的输入：拆成多个词要求全部命中（更符合搜歌直觉）
    q.split_whitespace().all(|w| hay.contains(w))
}

/// 把整个曲库按 `q` 过滤成下标列表（保持原顺序，未命中跳过）。
pub fn filter_indices(all: &[Haystack], q: &str) -> Vec<usize> {
    all.iter()
        .enumerate()
        .filter(|(_, h)| matches(h, q))
        .map(|(i, _)| i)
        .collect()
}

/// 目录路径的短显示：只留最后两段（`C:\Users\me\Music` → `me\Music`，`/home/me/Music` → `me/Music`）。
/// 路径本身不长的（≤ 2 段）原样返回。
pub fn short_dir(path: &str) -> String {
    let norm = path.replace('\\', "/");
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 {
        return path.to_string();
    }
    parts[parts.len() - 2..].join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(name: &str, singer: &str, album: &str) -> Haystack {
        Haystack {
            name: name.into(),
            singer: singer.into(),
            album: album.into(),
        }
    }

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches(&h("晴天", "周杰伦", "叶惠美"), ""));
        assert!(matches(&h("晴天", "周杰伦", "叶惠美"), "   "));
    }

    #[test]
    fn matches_name_singer_album_case_insensitively() {
        let s = h("Bohemian Rhapsody", "Queen", "A Night at the Opera");
        assert!(matches(&s, "bohemian"));
        assert!(matches(&s, "QUEEN"));
        assert!(matches(&s, "opera"));
        assert!(!matches(&s, "beatles"));
    }

    #[test]
    fn chinese_fields_match() {
        let s = h("晴天", "周杰伦", "叶惠美");
        assert!(matches(&s, "晴天"));
        assert!(matches(&s, "周杰伦"));
        assert!(matches(&s, "叶惠美"));
        assert!(!matches(&s, "雨天"));
    }

    #[test]
    fn multi_word_query_requires_all_terms() {
        let s = h("晴天", "周杰伦", "叶惠美");
        assert!(matches(&s, "周杰伦 晴天"));
        assert!(matches(&s, "晴天 叶惠美"));
        // 有一个词不命中就整体不命中
        assert!(!matches(&s, "周杰伦 雨天"));
    }

    #[test]
    fn filter_indices_keeps_order_and_skips() {
        let all = vec![
            h("晴天", "周杰伦", "叶惠美"),
            h("稻香", "周杰伦", "魔杰座"),
            h("夜曲", "周杰伦", "十一月的萧邦"),
            h("Bohemian Rhapsody", "Queen", ""),
        ];
        assert_eq!(filter_indices(&all, ""), vec![0, 1, 2, 3]);
        assert_eq!(filter_indices(&all, "周杰伦"), vec![0, 1, 2]);
        assert_eq!(filter_indices(&all, "杰伦 稻香"), vec![1]);
        assert_eq!(filter_indices(&all, "queen"), vec![3]);
        assert!(filter_indices(&all, "不存在").is_empty());
    }

    #[test]
    fn short_dir_keeps_last_two_segments() {
        assert_eq!(short_dir("/Users/me/Music/Library"), "Music/Library");
        assert_eq!(short_dir("C:\\Users\\me\\Music"), "me/Music");
        // 段数不多时原样返回（保留原分隔符）
        assert_eq!(short_dir("/Music"), "/Music");
        assert_eq!(short_dir("Music"), "Music");
    }
}
