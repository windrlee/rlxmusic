//! 列表内搜索的**纯逻辑**：给「已经加载在内存里的行」做本地筛选。
//!
//! 与 `local_view` 的分工：那边专门服务「本地音乐」视图（数据源 `MusicInfo[]`），
//! 这里的输入是任意「歌名 + 歌手 + 专辑」三元组，供**歌单详情 / 榜单 / 收藏 /
//! 待播清单 / 搜索结果**共用的一个筛选框使用。
//! 上游把这件事做成每个列表自己的输入框（#2785 / #2788 / #2525 / #1931），
//! 我们抽成一份纯函数，四五个列表共用同一套匹配规则，行为可预期也好测。
//!
//! 匹配规则与 `local_view::matches` 一致（用户已经熟悉这套）：
//! 大小写不敏感、多词 AND、`name/singer/album` 拼在一起找。

/// 一行能被搜到的三个字段。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub name: String,
    pub singer: String,
    pub album: String,
}

impl Item {
    pub fn new(name: impl Into<String>, singer: impl Into<String>, album: impl Into<String>) -> Self {
        Self { name: name.into(), singer: singer.into(), album: album.into() }
    }
}

/// Borrow the three fields, normalize the query once and reuse row storage.
pub fn filter_fields<'a>(
    rows: impl ExactSizeIterator<Item = (&'a str, &'a str, &'a str)>,
    query: &str,
) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..rows.len()).collect();
    }
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut buf = String::new();
    rows.enumerate().filter_map(|(i, (name, singer, album))| {
        buf.clear();
        for value in [name, singer, album] {
            buf.push_str(value);
            buf.push(' ');
        }
        if buf.is_ascii() {
            buf.make_ascii_lowercase();
        } else if buf.chars().any(char::is_uppercase) {
            buf = buf.to_lowercase();
        }
        terms.iter().all(|term| buf.contains(term)).then_some(i)
    }).collect()
}

/// 单个条目是否命中关键词（空关键词 → 全部命中）。
pub fn hit(item: &Item, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {} {}", item.name, item.singer, item.album).to_lowercase();
    q.split_whitespace().all(|w| hay.contains(w))
}

/// 过滤成**下标列表**（保持原顺序）。
///
/// 返回下标而不是条目本身，是因为界面上的「第 i 行」同时是数据源下标
/// （点播/喜欢/加入歌单都按下标回查原数组），筛选后不能丢掉这层对应关系。
pub fn filter(items: &[Item], q: &str) -> Vec<usize> {
    filter_fields(items.iter().map(|it| (it.name.as_str(), it.singer.as_str(), it.album.as_str())), q)
}

/// 筛选后「点第 `pos` 行」在**原数组**里的下标（越界返回 `None`）。
pub fn source_index(visible: &[usize], pos: usize) -> Option<usize> {
    visible.get(pos).copied()
}

/// 列表内搜索的滚动/翻页状态机：筛选一变就要把滚动归零。
///
/// 单独抽出来是因为「什么时候清滚动」很容易漏（第 13 轮加筛选就漏过一次，
/// 结果筛选后列表卡在半空中）。改成纯函数后单测直接钉住。
pub fn apply_query(new_vis: &[usize], first_row: &mut usize) {
    *first_row = 0;
    if new_vis.is_empty() {
        *first_row = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::new("晴天", "周杰伦", "叶惠美"),
            Item::new("稻香", "周杰伦", "魔杰座"),
            Item::new("Bohemian Rhapsody", "Queen", "A Night at the Opera"),
            Item::new("夜曲", "周杰伦", "十一月的萧邦"),
        ]
    }

    #[test]
    fn empty_query_keeps_every_row() {
        assert_eq!(filter(&items(), ""), vec![0, 1, 2, 3]);
        assert_eq!(filter(&items(), "   "), vec![0, 1, 2, 3]);
    }

    #[test]
    fn matches_name_singer_album_case_insensitively() {
        let all = items();
        assert_eq!(filter(&all, "jielun"), Vec::<usize>::new());
        assert_eq!(filter(&all, "QUEEN"), vec![2]);
        assert_eq!(filter(&all, "opera"), vec![2]);
        assert_eq!(filter(&all, "叶惠美"), vec![0]);
    }

    #[test]
    fn multi_word_query_requires_all_terms() {
        let all = items();
        // 「周杰伦 晴天」：歌手 + 歌名都要命中
        assert_eq!(filter(&all, "周杰伦 晴天"), vec![0]);
        assert_eq!(filter(&all, "周杰伦 夜曲"), vec![3]);
        assert!(filter(&all, "周杰伦 雨天").is_empty());
        // 顺序无关
        assert_eq!(filter(&all, "晴天 周杰伦"), vec![0]);
    }

    #[test]
    fn source_index_maps_visible_position_back_to_data_row() {
        let all = items();
        let vis = filter(&all, "周杰伦");
        assert_eq!(vis, vec![0, 1, 3]);
        assert_eq!(source_index(&vis, 0), Some(0));
        assert_eq!(source_index(&vis, 1), Some(1));
        assert_eq!(source_index(&vis, 2), Some(3));
        assert_eq!(source_index(&vis, 3), None, "越界不能静默取到 0");
    }

    #[test]
    fn applying_a_query_resets_scroll() {
        let mut first_row = 7usize;
        apply_query(&[0, 1], &mut first_row);
        assert_eq!(first_row, 0, "筛选一变必须回顶，否则列表停在半空");
    }
}
