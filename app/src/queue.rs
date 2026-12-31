//! 待播队列：逐条移植上游 `stores/player.ts` 的队列部分。
//!
//! 上游是 Vue 里的一个可变对象 + `load(i)` 触发 `<audio>` 重新加载；GPUI 版把
//! 「数据结构 + 索引规则」抽成这个纯逻辑模块（不起 UI、不碰 IO、不联网），
//! 这样换歌规则可以像 `lyric.rs` / `aggregate.rs` 一样被单测钉住，
//! 回调侧只负责「拿结果 → 触发播放」。
//!
//! 与上游一一对应的函数名见每个方法的文档注释。

use lx_core::MusicInfo;

/// 循环模式。上游是 `settings.repeat: 'off' | 'all' | 'one'`，
/// 点一下按 `all → one → off → all` 轮转（`cycleRepeat`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn cycle(self) -> Self {
        match self {
            // 上游：all → one → off → all
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
            Repeat::Off => Repeat::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Repeat::Off => "不循环",
            Repeat::All => "列表循环",
            Repeat::One => "单曲循环",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "all" => Repeat::All,
            "one" => Repeat::One,
            _ => Repeat::Off,
        }
    }
}

/// 待播清单。`index` 恒指向“正在播/将要播”的那一项；`songs` 为空时 `index` 无意义。
#[derive(Clone, Debug, Default)]
pub struct Queue {
    pub songs: Vec<MusicInfo>,
    pub index: usize,
    /// 随机模式下走过的位置栈（`prev` 靠它回退）。对应上游的 `history`。
    pub history: Vec<usize>,
}

impl Queue {
    pub fn len(&self) -> usize {
        self.songs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.songs.is_empty()
    }

    pub fn current(&self) -> Option<&MusicInfo> {
        self.songs.get(self.index)
    }

    /// 上游 `playList(list, start)`：整份替换清单、清空随机历史、返回要播的索引。
    pub fn set_list(&mut self, list: Vec<MusicInfo>, start: usize) -> Option<usize> {
        if list.is_empty() {
            self.songs.clear();
            self.index = 0;
            self.history.clear();
            return None;
        }
        self.songs = list;
        self.history.clear();
        self.index = start.min(self.songs.len() - 1);
        Some(self.index)
    }

    /// 上游 `playSong(song)`：已在清单里就直接跳过去，否则插到**当前项之后**并跳过去。
    pub fn play_song(&mut self, song: MusicInfo) -> usize {
        if let Some(i) = self.songs.iter().position(|s| s.id == song.id) {
            self.index = i;
            return i;
        }
        if self.songs.is_empty() {
            self.songs.push(song);
            self.index = 0;
            return 0;
        }
        let at = self.index + 1;
        self.songs.insert(at, song);
        self.index = at;
        at
    }

    /// 跳到清单里第 `i` 项（面板里点「接下来播放」的某一行 = 上游 `playSong(s)`
    /// 找到同 id 的那一项再 `load(i)`）。越界返回 `false` 且不改指针。
    pub fn jump(&mut self, i: usize) -> bool {
        if i >= self.songs.len() {
            return false;
        }
        self.index = i;
        true
    }

    /// 上游 `playNext(song)`：把它插到当前项之后（已在清单别处则先摘下来）。
    /// 返回 `false` 表示它已经是当前项，什么也没做。
    pub fn play_next(&mut self, song: MusicInfo) -> bool {
        if let Some(i) = self.songs.iter().position(|s| s.id == song.id) {
            if i == self.index {
                return false;
            }
            self.songs.remove(i);
            if i < self.index {
                self.index -= 1;
            }
        }
        let at = self.index + 1;
        self.songs.insert(at, song);
        true
    }

    /// 上游 `addToQueue(songs)`：按 id 去重后追加，返回新增数量。
    pub fn add(&mut self, songs: Vec<MusicInfo>) -> usize {
        let have: std::collections::HashSet<String> = self.songs.iter().map(|s| s.id.clone()).collect();
        let fresh: Vec<MusicInfo> = songs.into_iter().filter(|s| !have.contains(&s.id)).collect();
        let n = fresh.len();
        self.songs.extend(fresh);
        n
    }

    /// 上游 `removeFromQueue(i)`：不能删当前项；删的是当前项之前则索引前移。
    /// 返回 `false` 表示没删（越界或正好是当前项）。
    pub fn remove(&mut self, i: usize) -> bool {
        if i >= self.songs.len() || i == self.index {
            return false;
        }
        self.songs.remove(i);
        if i < self.index {
            self.index -= 1;
        }
        true
    }

    /// 上游 `clearQueue()`：只留当前项。
    pub fn clear_to_current(&mut self) {
        if let Some(cur) = self.songs.get(self.index).cloned() {
            self.songs = vec![cur];
            self.index = 0;
        } else {
            self.songs.clear();
            self.index = 0;
        }
    }

    /// 上游 `next(auto)`。`pick` 是 `[0, n)` 的随机源（测试里可以传确定性序列）。
    ///
    /// 返回 `None` = 停止播放（清单放完 + `repeat=off` + 是自动切歌）。
    pub fn next_index(
        &mut self,
        auto: bool,
        shuffle: bool,
        repeat: Repeat,
        mut pick: impl FnMut(usize) -> usize,
    ) -> Option<usize> {
        let n = self.songs.len();
        if n == 0 {
            return None;
        }
        let target = if shuffle && n > 1 {
            let mut i = pick(n) % n;
            // 上游是个 do-while：随机到当前项就重来（n>1 时一定收敛）。
            let mut guard = 0;
            while i == self.index && guard < n * 2 {
                i = pick(n) % n;
                guard += 1;
            }
            i
        } else {
            let mut i = self.index + 1;
            if i >= n {
                if auto && repeat == Repeat::Off {
                    return None;
                }
                i = 0;
            }
            i
        };
        self.history.push(self.index);
        self.index = target;
        Some(target)
    }

    /// 上游 `prev()`（不带上游“超过 3 秒回本首开头”那条，那个由调用方按 `pos` 判断）。
    /// 随机模式下优先走 `history` 栈。
    pub fn prev_index(&mut self, shuffle: bool) -> Option<usize> {
        let n = self.songs.len();
        if n == 0 {
            return None;
        }
        let back = if shuffle { self.history.pop() } else { None };
        let target = back.map(|i| i.min(n - 1)).unwrap_or((self.index + n - 1) % n);
        self.index = target;
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> MusicInfo {
        MusicInfo::online("kw", id, format!("歌{id}"), "歌手")
    }

    fn ids(q: &Queue) -> Vec<String> {
        q.songs.iter().map(|s| s.id.clone()).collect()
    }

    #[test]
    fn set_list_and_bounds() {
        let mut q = Queue::default();
        assert_eq!(q.set_list(vec![song("a"), song("b")], 5), Some(1), "start 越界应收敛到末尾");
        assert_eq!(q.index, 1);
        assert_eq!(q.current().map(|s| s.id.as_str()), Some("kw_b"));
        assert_eq!(q.set_list(vec![], 0), None);
        assert!(q.is_empty());
    }

    #[test]
    fn next_wraps_but_stops_on_auto_with_repeat_off() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b")], 1);
        // 非自动：到末尾回到 0
        assert_eq!(q.next_index(false, false, Repeat::Off, |n| n), Some(0));
        // 自动 + repeat off：末尾停
        q.index = 1;
        assert_eq!(q.next_index(true, false, Repeat::Off, |n| n), None);
        // 自动 + repeat all：到末尾回 0
        assert_eq!(q.next_index(true, false, Repeat::All, |n| n), Some(0));
    }

    #[test]
    fn shuffle_never_stays_and_records_history() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 0);
        // 故意先给当前项，模拟“随机到同一个” -> 必须重试
        let mut seq = vec![0, 2].into_iter();
        let got = q.next_index(false, true, Repeat::Off, |_| seq.next().unwrap());
        assert_eq!(got, Some(2), "随机到当前项应当重试，不能原地不动");
        assert_eq!(q.history, vec![0], "走过的位置要入栈");
    }

    #[test]
    fn prev_uses_history_only_when_shuffling() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 0);
        q.history = vec![2, 1];
        // 顺序模式：忽略 history，走 index-1
        assert_eq!(q.prev_index(false), Some(2), "0 的前一个是末尾");
        // 随机模式：从 history 弹栈
        q.index = 0;
        assert_eq!(q.prev_index(true), Some(1));
        assert_eq!(q.history, vec![2]);
    }

    #[test]
    fn play_song_inserts_after_current_or_jumps() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b")], 0);
        // 新歌：插到当前项之后并跳过去
        assert_eq!(q.play_song(song("x")), 1);
        assert_eq!(ids(&q), ["kw_a", "kw_x", "kw_b"]);
        // 已在清单：直接跳，不重复插
        assert_eq!(q.play_song(song("b")), 2);
        assert_eq!(ids(&q), ["kw_a", "kw_x", "kw_b"]);
        // 空清单
        let mut empty = Queue::default();
        assert_eq!(empty.play_song(song("z")), 0);
        assert_eq!(ids(&empty), ["kw_z"]);
    }

    #[test]
    fn play_next_moves_existing_and_rejects_current() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 2); // 正在播 c
        // 已是当前项 -> 什么都不做
        assert!(!q.play_next(song("c")));
        assert_eq!(ids(&q), ["kw_a", "kw_b", "kw_c"]);
        // 把 a（在当前项之前）挪到当前项之后：索引要跟着前移
        assert!(q.play_next(song("a")));
        assert_eq!(ids(&q), ["kw_b", "kw_c", "kw_a"]);
        assert_eq!(q.current().map(|s| s.id.as_str()), Some("kw_c"), "当前项不能跟着变");
        // 新歌插到当前项之后（当前项是索引 1 的 c → d 落在索引 2）
        assert!(q.play_next(song("d")));
        assert_eq!(ids(&q), ["kw_b", "kw_c", "kw_d", "kw_a"]);
        assert_eq!(q.current().map(|s| s.id.as_str()), Some("kw_c"));
    }

    #[test]
    fn jump_moves_index_and_rejects_out_of_range() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 0);
        assert!(q.jump(2));
        assert_eq!(q.current().map(|s| s.id.as_str()), Some("kw_c"));
        assert!(!q.jump(3), "越界返回 false");
        assert_eq!(q.index, 2, "越界不能改指针");
    }

    #[test]
    fn add_dedupes_by_id() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b")], 0);
        let added = q.add(vec![song("b"), song("c"), song("c")]);
        // 上游用 Set(have) 判重，重复的新歌也会各算一次“新”（fresh 里可以重复）
        assert_eq!(added, 2, "b 已存在被跳过，两个 c 都算新增");
        assert_eq!(ids(&q), ["kw_a", "kw_b", "kw_c", "kw_c"]);
    }

    #[test]
    fn remove_protects_current_and_fixes_index() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 2);
        assert!(!q.remove(2), "不能删正在播的那首");
        assert!(q.remove(0), "删当前项之前的项应成功");
        assert_eq!(ids(&q), ["kw_b", "kw_c"]);
        assert_eq!(q.index, 1, "删了前面的项，索引要前移，仍指向 c");
        assert!(!q.remove(9), "越界返回 false");
    }

    #[test]
    fn clear_keeps_only_current() {
        let mut q = Queue::default();
        q.set_list(vec![song("a"), song("b"), song("c")], 1);
        q.clear_to_current();
        assert_eq!(ids(&q), ["kw_b"]);
        assert_eq!(q.index, 0);
        // 空清单时清空也安全
        let mut empty = Queue::default();
        empty.clear_to_current();
        assert!(empty.is_empty());
    }

    #[test]
    fn repeat_cycle_matches_upstream_order() {
        // 上游 cycleRepeat：all → one → off → all
        assert_eq!(Repeat::All.cycle(), Repeat::One);
        assert_eq!(Repeat::One.cycle(), Repeat::Off);
        assert_eq!(Repeat::Off.cycle(), Repeat::All);
        assert_eq!(Repeat::parse("one"), Repeat::One);
        assert_eq!(Repeat::parse("???"), Repeat::Off);
    }
}
