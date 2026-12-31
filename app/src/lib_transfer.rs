//! 曲库的**导入 / 导出**（纯逻辑）：换机器、换客户端迁移歌单用。
//!
//! 上游没有这个入口（#2667 / #3001 / #3097 / AM#1 反复在求），但我们和上游的
//! `library` 存档结构**本来就一致**（`{liked, playlists, recent}`，见 `library.rs`），
//! 所以「导出」就是把它原样写成 JSON，「导入」就是吃下这几种形状：
//!
//! 1. 完整曲库存档：`{liked, playlists, recent, favs}`
//! 2. 纯歌单数组：`[{id, name, createdAt, list:[...]}]`
//! 3. 只有歌单的「光壳」：`[{name, list}]`（某些第三方导出的就是这种）
//! 4. 纯歌曲数组：`[{name, singer, ...}]` → 导入成一份新歌单
//!
//! 合并策略一律是**只增不删**：已存在的歌单按名字合并（同名则把歌并进去、按 id 去重），
//! 陌生歌单新建。导入绝不删用户已有的东西——这是「迁移」而不是「同步」，
//! 宁可多留也不要有一次误删。

use crate::library::{Library, UserList};
use lx_core::MusicInfo;
use serde_json::Value;

/// 导入结果的摘要（提示行/日志用）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportSummary {
    /// 新建的歌单数。
    pub new_lists: usize,
    /// 真正新增进曲库的歌曲数（新歌单内的 + 合并进已有歌单时去重后剩下的）。
    pub added_songs: usize,
    /// 被跳过的歌曲数（重复 / 解析失败）。
    pub skipped: usize,
    /// 有没有导入「我喜欢的音乐」。
    pub touched_liked: bool,
    /// 导入的存档里如果带收藏（favs），条数写在这儿。
    pub favs: usize,
}

impl ImportSummary {
    /// 给界面用的一句话。
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.new_lists > 0 {
            parts.push(format!("新建 {} 份歌单", self.new_lists));
        }
        if self.added_songs > 0 {
            parts.push(format!("新增 {} 首歌", self.added_songs));
        }
        if self.touched_liked {
            parts.push("合并了我喜欢的音乐".into());
        }
        if self.favs > 0 {
            parts.push(format!("{} 个收藏歌单", self.favs));
        }
        if self.skipped > 0 {
            parts.push(format!("跳过 {} 条", self.skipped));
        }
        if parts.is_empty() {
            "没有可导入的内容".into()
        } else {
            parts.join("，")
        }
    }
}

/// 导出当前曲库成 JSON 文本（结构就是上游存档结构，可直接被两边读走）。
pub fn export_library(lib: &Library) -> String {
    serde_json::to_string_pretty(&lib.to_store()).unwrap_or_else(|_| "{}".into())
}

/// 从一段 JSON 里解析出「歌单列表」+「喜欢的音乐」，不认识就返回空。
fn parse_playlists(v: &Value) -> (Vec<UserList>, Option<Vec<MusicInfo>>) {
    let mut lists: Vec<UserList> = Vec::new();
    let mut liked: Option<Vec<MusicInfo>> = None;
    match v {
        // ① 完整存档：liked + playlists
        Value::Object(o) => {
            if let Some(l) = o.get("liked") {
                if let Ok(u) = serde_json::from_value::<UserList>(l.clone()) {
                    if !u.list.is_empty() {
                        liked = Some(u.list);
                    }
                }
            }
            if let Ok(ps) = serde_json::from_value::<Vec<UserList>>(o.get("playlists").cloned().unwrap_or(Value::Null)) {
                lists = ps;
            }
        }
        // ②/③/④ 数组：逐项判断是歌单还是单曲
        Value::Array(a) => {
            let mut songs: Vec<MusicInfo> = Vec::new();
            for item in a {
                // 有 `list` 字段就是歌单（即使 id 缺失也能补一个）
                if item.get("list").is_some_and(|l| l.is_array()) {
                    if let Ok(mut u) = serde_json::from_value::<UserList>(item.clone()) {
                        if u.name.trim().is_empty() {
                            u.name = "导入的歌单".into();
                        }
                        lists.push(u);
                    } else if let Some(name) = item["name"].as_str() {
                        // list 里的条目解析失败时 still 保留歌单壳（下面再逐首试）
                        let songs: Vec<MusicInfo> = item["list"]
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| serde_json::from_value::<MusicInfo>(x.clone()).ok()).collect())
                            .unwrap_or_default();
                        lists.push(UserList {
                            id: format!("ul_imp_{}", lists.len()),
                            name: name.to_string(),
                            created_at: 0,
                            list: songs,
                        });
                    }
                } else if let Ok(m) = serde_json::from_value::<MusicInfo>(item.clone()) {
                    songs.push(m);
                }
            }
            if !songs.is_empty() {
                // 纯歌曲数组 → 当成一份新歌单
                lists.push(UserList {
                    id: format!("ul_imp_songs_{}", lists.len()),
                    name: "导入的歌曲".into(),
                    created_at: 0,
                    list: songs,
                });
            }
        }
        _ => {}
    }
    (lists, liked)
}

/// 把 `imported` 合并进 `lib`（只增不删）。返回摘要。
///
/// `uid` 用来给「没有 id / 撞 id」的歌单造新 id（由调用方传入，保证模块确定、可测）。
pub fn import_into(lib: &mut Library, v: &Value, uid: &str, now_secs: u64) -> ImportSummary {
    let (lists, liked) = parse_playlists(v);
    let mut sum = ImportSummary::default();

    if let Some(songs) = liked {
        let added = lib.add_to_list("love", songs);
        sum.added_songs += added;
        sum.touched_liked = true;
    }

    // 收藏歌单（favs）：按 id 去重补进来。
    let favs_v = v.get("favs").cloned().unwrap_or(Value::Null);
    if let Ok(mut favs) = serde_json::from_value::<Vec<crate::library::FavList>>(favs_v.clone()) {
        favs.retain(|f| !lib.is_fav(&f.id));
        sum.favs = favs.len();
        lib.favs.append(&mut favs);
    } else if let Some(arr) = favs_v.as_array() {
        // 形状不匹配时至少把条数报出来，别静默吞掉
        sum.favs = arr.len();
    }

    for (i, mut l) in lists.into_iter().enumerate() {
        let total_before = l.list.len();
        // 空歌单：也值得保留（用户可能只是把壳搬过来）
        let name = l.name.trim().to_string();
        let name = if name.is_empty() { "导入的歌单".to_string() } else { name };
        // 同名 → 合并进已有那份（避免同一份歌单导两次变两份）
        let target = lib
            .playlists
            .iter()
            .position(|p| p.name == name)
            .or_else(|| {
                // 同名没找到但 id 撞上了（同一份存档重复导入）→ 也当合并
                if !l.id.is_empty() {
                    lib.playlists.iter().position(|p| p.id == l.id)
                } else {
                    None
                }
            });
        match target {
            Some(idx) => {
                let id = lib.playlists[idx].id.clone();
                let added = lib.add_to_list(&id, std::mem::take(&mut l.list));
                sum.added_songs += added;
                sum.skipped += total_before - added;
            }
            None => {
                // 新歌单：id 可能缺/撞，统一造一个
                let want_id = if l.id.trim().is_empty() || lib.playlists.iter().any(|p| p.id == l.id) {
                    format!("ul_{uid}_{i}")
                } else {
                    l.id.clone()
                };
                let before = l.list.len();
                l.list.retain(|s| !s.id.is_empty());
                let dropped = before - l.list.len();
                sum.skipped += dropped;
                // 新歌单里的每一首都是新增（自检里发现过这里漏记，摘要会写成「新建 1 份歌单，新增 0 首歌」）。
                sum.added_songs += l.list.len();
                lib.playlists.push(UserList {
                    id: want_id,
                    name,
                    created_at: if l.created_at == 0 { now_secs } else { l.created_at },
                    list: l.list,
                });
                sum.new_lists += 1;
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn song(id: &str, name: &str) -> MusicInfo {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "singer": "周杰伦",
            "source": "kw",
            "meta": { "songId": format!("kw_{id}") }
        }))
        .unwrap()
    }

    fn lib_with_two() -> Library {
        let mut l = Library::with_now(100);
        l.liked.list.push(song("kw_1", "晴天"));
        l.playlists.push(UserList {
            id: "ul_a".into(),
            name: "通勤".into(),
            created_at: 1,
            list: vec![song("kw_1", "晴天"), song("kw_2", "稻香")],
        });
        l
    }

    #[test]
    fn export_then_import_round_trips_without_duplicates() {
        let src = lib_with_two();
        let text = export_library(&src);
        let v: Value = serde_json::from_str(&text).unwrap();
        // 导回同一份曲库：同名歌单应合并、歌曲全被去重
        let mut dst = src.clone();
        let sum = import_into(&mut dst, &v, "u1", 999);
        assert_eq!(sum.new_lists, 0, "同名歌单不能变两份");
        assert_eq!(sum.added_songs, 0, "同一首不能重复进歌单");
        assert!(sum.touched_liked);
        assert_eq!(dst.playlists.len(), 1);
        assert_eq!(dst.playlists[0].list.len(), 2);
        assert_eq!(dst.liked.list.len(), 1);
    }

    #[test]
    fn importing_into_a_fresh_library_creates_the_list() {
        let src = lib_with_two();
        let v = src.to_store();
        let mut dst = Library::with_now(500);
        let sum = import_into(&mut dst, &v, "u1", 999);
        assert_eq!(sum.new_lists, 1);
        assert_eq!(sum.added_songs, 3, "2 首歌单曲 + 1 首喜欢的音乐（新歌单里每首都算新增）");
        assert_eq!(dst.playlists.len(), 1);
        assert_eq!(dst.playlists[0].name, "通勤");
        assert_eq!(dst.playlists[0].list.len(), 2);
        assert_eq!(dst.liked.list.len(), 1, "我喜欢的音乐也一起搬过来");
        assert_eq!(dst.playlists[0].created_at, 1, "原有时间戳保留");
    }

    #[test]
    fn plain_song_array_becomes_a_new_list() {
        let v = json!([
            { "id": "kw_9", "name": "夜曲", "singer": "周杰伦", "source": "kw", "meta": { "songId": "kw_9" } }
        ]);
        let mut dst = Library::with_now(1);
        let sum = import_into(&mut dst, &v, "u2", 42);
        assert_eq!(sum.new_lists, 1);
        assert_eq!(sum.added_songs, 1, "新歌单里的曲目要计入新增");
        assert_eq!(dst.playlists[0].name, "导入的歌曲");
        assert_eq!(dst.playlists[0].list[0].name, "夜曲");
    }

    #[test]
    fn list_without_ids_gets_generated_ids_and_keeps_songs() {
        // 第三方导出的「光壳」：只有 name + list，没有 id / createdAt
        let v = json!([
            { "name": "老歌单", "list": [
                { "id": "kw_1", "name": "晴天", "singer": "周杰伦", "source": "kw", "meta": { "songId": "kw_1" } }
            ] }
        ]);
        let mut dst = Library::with_now(1);
        let sum = import_into(&mut dst, &v, "u3", 7);
        assert_eq!(sum.new_lists, 1);
        assert_eq!(dst.playlists[0].name, "老歌单");
        assert!(dst.playlists[0].id.starts_with("ul_"), "id 得是 ul_ 开头（详情页靠它判自建）");
        assert_eq!(dst.playlists[0].created_at, 7, "缺 createdAt 时用传入时间");
        assert_eq!(dst.playlists[0].list.len(), 1);
    }

    #[test]
    fn garbage_is_reported_as_nothing_importable() {
        let mut dst = Library::with_now(1);
        let sum = import_into(&mut dst, &json!("not json shape"), "u", 1);
        assert_eq!(sum, ImportSummary::default());
        assert_eq!(sum.label(), "没有可导入的内容");
        // 空对象同理
        let sum2 = import_into(&mut dst, &json!({}), "u", 1);
        assert_eq!(sum2.new_lists, 0);
        assert_eq!(sum2.added_songs, 0);
    }

    #[test]
    fn summary_label_reads_like_a_sentence() {
        let s = ImportSummary { new_lists: 2, added_songs: 13, skipped: 1, touched_liked: true, favs: 0 };
        assert_eq!(s.label(), "新建 2 份歌单，新增 13 首歌，合并了我喜欢的音乐，跳过 1 条");
    }
}
