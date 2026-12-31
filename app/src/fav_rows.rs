//! 收藏页的**行模型**（纯逻辑，无 UI / 无 IO）。
//!
//! 为什么把它单独抽出来：收藏页以前是卡片网格，一屏只能放 4~6 张，
//! 收藏多了「一屏看不到几个」（用户反馈）。现在改成**列表**：
//!
//! | 顺序 | 行 | 说明 |
//! |---|---|---|
//! | 1 | 我喜欢的音乐 | 常量行，永远在，带 ♥ 图标 |
//! | 2 | 最近播放 | 常量行，永远在 |
//! | 3.. | 自建歌单（`library.playlists`） | 本地数据，带删除 ✕ |
//! | .. | 收藏歌单（`library.favs`） | 平台歌单，带取消收藏 ♥ |
//!
//! 合并成一份 `Vec<FavRow>` 之后，渲染就是普通窗口化列表
//! （`visible_row_count` + `scroll_step_px_bound`），一屏能放 9~10 行。
//!
//! **为什么先自建再收藏**：自建歌单是「我的」，用户自己建的东西要
//! 排在平台收藏前面（跟上游「我的歌单」在上、收藏在下一致）。

use crate::library::{FavList, UserList};

/// 收藏页的一行。
#[derive(Clone, Debug, PartialEq)]
pub enum FavRow {
    /// 「我喜欢的音乐」常量行。
    Liked { count: usize },
    /// 「最近播放」常量行。
    Recent { count: usize },
    /// 自建歌单（`UserList.id`）。
    User { id: String, name: String, count: usize },
    /// 收藏的平台歌单（下标指向 `favs`）。
    Fav { idx: usize },
}

impl FavRow {
    /// 行首的图标色是不是强调色（「我喜欢的音乐」用红心）。
    pub fn is_accent(&self) -> bool {
        matches!(self, FavRow::Liked { .. })
    }
}

/// 把三个数据源拼成一份列表（顺序见模块注释）。
pub fn build(
    liked_n: usize,
    recent_n: usize,
    user_lists: &[UserList],
    favs: &[FavList],
) -> Vec<FavRow> {
    let mut rows = Vec::with_capacity(2 + user_lists.len() + favs.len());
    rows.push(FavRow::Liked { count: liked_n });
    rows.push(FavRow::Recent { count: recent_n });
    for l in user_lists {
        rows.push(FavRow::User {
            id: l.id.clone(),
            name: l.name.clone(),
            count: l.list.len(),
        });
    }
    for i in 0..favs.len() {
        rows.push(FavRow::Fav { idx: i });
    }
    rows
}

/// 窗口化的可见区间 `[start, end)`（手写窗口化列表没有虚拟滚动）。
///
/// `visible` 是 `visible_row_count` 算出来的可见行数（含向上取整多画的一行），
/// `start` 会被夹到 `max_first_row(total, visible)`，保证滚到底不会露出空白。
pub fn window(total: usize, start: usize, visible: usize) -> (usize, usize) {
    if total == 0 {
        return (0, 0);
    }
    let clamped = start.min(total.saturating_sub(visible.max(1)));
    (clamped, (clamped + visible.max(1)).min(total))
}

/// 一份列表总高（像素），滚动条滑块用。
pub fn content_height(total: usize, row_h: f32) -> f32 {
    total as f32 * row_h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str, n: usize) -> UserList {
        UserList {
            id: id.into(),
            name: format!("自建{id}"),
            created_at: 0,
            list: (0..n)
                .map(|i| lx_core::MusicInfo::online("kw", format!("{id}{i}"), "x", "y"))
                .collect(),
        }
    }

    fn fav(id: &str) -> FavList {
        FavList {
            id: id.into(),
            name: format!("收藏{id}"),
            img: String::new(),
            author: String::new(),
            play_count: String::new(),
            total: None,
            desc: None,
            source: "kw".into(),
            created_at: 0,
        }
    }

    /// 两个常量行永远在最前面，然后自建、最后收藏。
    #[test]
    fn build_orders_system_user_then_fav() {
        let rows = build(3, 5, &[user("u1", 2)], &[fav("f1"), fav("f2")]);
        assert_eq!(
            rows,
            vec![
                FavRow::Liked { count: 3 },
                FavRow::Recent { count: 5 },
                FavRow::User { id: "u1".into(), name: "自建u1".into(), count: 2 },
                FavRow::Fav { idx: 0 },
                FavRow::Fav { idx: 1 },
            ]
        );
        // 空收藏也仍然有两个常量行（不能空态什么都不显示）
        let rows = build(0, 0, &[], &[]);
        assert_eq!(rows.len(), 2);
    }

    /// 只有「我喜欢的音乐」用强调（红心），其它都不。
    #[test]
    fn only_liked_row_is_accent() {
        assert!(FavRow::Liked { count: 1 }.is_accent());
        assert!(!FavRow::Recent { count: 1 }.is_accent());
        assert!(!FavRow::User { id: "u".into(), name: "n".into(), count: 0 }.is_accent());
        assert!(!FavRow::Fav { idx: 0 }.is_accent());
    }

    /// 窗口化：起点被夹住、不越界；总量为 0 时返回空区间。
    #[test]
    fn window_clamps_and_never_overflows() {
        assert_eq!(window(0, 0, 10), (0, 0));
        // 一屏 10 行、共 30 行 → 从 0 开始画 10 行
        assert_eq!(window(30, 0, 10), (0, 10));
        // 中间
        assert_eq!(window(30, 12, 10), (12, 22));
        // 起点过大被夹到 20（30-10）
        assert_eq!(window(30, 999, 10), (20, 30));
        // 内容比一屏少：全画，不出空白
        assert_eq!(window(3, 5, 10), (0, 3));
        // visible=0 也要至少画 1 行（否则整页空白）
        assert_eq!(window(3, 0, 0), (0, 1));
    }

    /// 列表总高 = 行数 × 行高（滚动条长度按它算）。
    #[test]
    fn content_height_is_rows_times_row_h() {
        assert_eq!(content_height(10, 64.0), 640.0);
        assert_eq!(content_height(0, 64.0), 0.0);
    }
}
