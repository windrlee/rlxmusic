//! 「曲库」数据：最近播放 / 我喜欢的音乐 / 自建播放列表。
//!
//! 逐条移植上游 `stores/library.ts`。上游是响应式对象 +
//! `api.storeGet/storeSet('library')`；这里把**数据结构 + 增删规则**抽成纯逻辑模块
//! （不起 UI、不碰 IO），GPUI 侧只负责「改数据 → 打脏标记 → 去抖落盘」。
//!
//! 与上游一一对应的函数名见每个方法的文档注释。落盘键就是 `library`，
//! JSON 结构与上游完全一致（`{liked, playlists, recent}`），便于两边互换存档。

use lx_core::MusicInfo;
use serde::{Deserialize, Serialize};

/// WY accepts a session-only credential after the playlist ID.
pub fn stored_playlist_id<'a>(source: &str, id: &'a str) -> &'a str {
    if source == "wy" {
        if let Some((link, _)) = id.split_once("###") { return link.trim(); }
    }
    id
}

/// 最近播放的上限（上游 `addRecent`: `.slice(0, 200)`）。
pub const RECENT_MAX: usize = 200;

/// 上游 `UserList`：`{id, name, createdAt, list}`。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UserList {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub list: Vec<MusicInfo>,
}

impl UserList {
    /// 上游默认值：`{id:'love', name:'我喜欢的音乐', createdAt: Date.now(), list: []}`。
    pub fn liked_default(now_secs: u64) -> Self {
        Self { id: "love".into(), name: "我喜欢的音乐".into(), created_at: now_secs, list: Vec::new() }
    }
}

/// 收藏的（别人的）歌单：点 ♥ 存下来，之后进「我的收藏」里播放整张。
///
/// 与 `UserList`（自建歌单、装着 MusicInfo）不同，收藏的是**歌单本身**
/// （封面/作者/播放量），歌单里的歌要等点开时才用 `songlistDetail` 去拉 ——
/// 上游也是这个模型（收藏列表不存曲目）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct FavList {
    /// 平台侧的歌单 id（`SongListItem.id`，如 `digest-8__3602662459`）。
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub img: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub play_count: String,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default)]
    pub source: String,
    /// 收藏时间（秒；由调用方传入，模块不读时钟）。
    #[serde(default)]
    pub created_at: u64,
}

/// 上游 `interface Library`：`{liked, playlists, recent}`，本仓库额外加 `favs`。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub liked: UserList,
    #[serde(default)]
    pub playlists: Vec<UserList>,
    #[serde(default)]
    pub recent: Vec<MusicInfo>,
    /// 收藏的歌单（♥）。老存档没有这个键，靠 `serde(default)` 兜住。
    #[serde(default)]
    pub favs: Vec<FavList>,
}

impl Default for Library {
    fn default() -> Self {
        // 上游 `createdAt` 是 `Date.now()`；纯逻辑模块不读时钟，默认 0，
        // 真正建库时由调用方 `with_now()` 传入。
        Self { liked: UserList::liked_default(0), playlists: Vec::new(), recent: Vec::new(), favs: Vec::new() }
    }
}

impl Library {
    /// 新建一份空曲库（`createdAt` 用传入的时间戳，避免模块里读时钟）。
    pub fn with_now(now_secs: u64) -> Self {
        Self { liked: UserList::liked_default(now_secs), playlists: Vec::new(), recent: Vec::new(), favs: Vec::new() }
    }

    /// 从 store 读回的对象里补齐缺省字段。
    /// 上游是 `Object.assign(library, saved)`：读回来的旧存档可能没有 `liked`/`playlists`，
    /// 甚至 `liked.list` 缺失，这里逐字段兜住，避免一条坏存档把整个页面打崩。
    pub fn from_store(v: &serde_json::Value, now_secs: u64) -> Self {
        let mut lib = Library::with_now(now_secs);
        if v.is_object() {
            if let Ok(liked) = serde_json::from_value::<UserList>(v["liked"].clone()) {
                lib.liked = liked;
            }
            if let Ok(playlists) = serde_json::from_value::<Vec<UserList>>(v["playlists"].clone()) {
                lib.playlists = playlists;
            }
            if let Ok(recent) = serde_json::from_value::<Vec<MusicInfo>>(v["recent"].clone()) {
                lib.recent = recent;
            }
            if let Ok(favs) = serde_json::from_value::<Vec<FavList>>(v["favs"].clone()) {
                lib.favs = favs;
            }
        }
        lib
    }

    /// 上游 `addRecent(song)`：提到最前（按 id 去重）并截断到 200 条。
    /// 返回 `true` 表示真的变了（调用方据此打脏标记）。
    pub fn add_recent(&mut self, song: MusicInfo) -> bool {
        let before = (self.recent.first().map(|s| s.id.clone()), self.recent.len());
        self.recent.retain(|s| s.id != song.id);
        self.recent.insert(0, song);
        self.recent.truncate(RECENT_MAX);
        before.0.as_deref() != Some(self.recent[0].id.as_str()) || before.1 != self.recent.len()
    }

    /// 面板里的「最近播放」：排除正在播的那首，取前 `limit` 条
    /// （上游 QueuePanel: `library.recent.filter(s => s.id !== current?.id).slice(0, 20)`）。
    pub fn recent_except<'a>(&'a self, current_id: Option<&str>, limit: usize) -> Vec<&'a MusicInfo> {
        self.recent
            .iter()
            .filter(|s| Some(s.id.as_str()) != current_id)
            .take(limit)
            .collect()
    }

    /// 上游 `isLiked(song)`。
    pub fn is_liked(&self, song: &MusicInfo) -> bool {
        self.liked.list.iter().any(|s| s.id == song.id)
    }

    /// 上游 `toggleLike(song)`：已喜欢则取消，否则插到最前（`unshift`）。
    pub fn toggle_like(&mut self, song: MusicInfo) -> bool {
        if let Some(i) = self.liked.list.iter().position(|s| s.id == song.id) {
            self.liked.list.remove(i);
            false
        } else {
            self.liked.list.insert(0, song);
            true
        }
    }

    /// 上游 `findList(id)`：`love` 是「我喜欢的音乐」，其余在 `playlists` 里找。
    pub fn find_list(&self, id: &str) -> Option<&UserList> {
        if id == "love" {
            return Some(&self.liked);
        }
        self.playlists.iter().find(|l| l.id == id)
    }

    /// 上游 `createPlaylist(name, songs)`：`id = "ul_" + uid()`（uid 由调用方给，
    /// 保证这个模块完全确定、可测）。返回新建列表的下标。
    pub fn create_playlist(&mut self, uid: &str, name: &str, songs: Vec<MusicInfo>, now_secs: u64) -> usize {
        let name = name.trim();
        let l = UserList {
            id: format!("ul_{uid}"),
            name: if name.is_empty() { "新建播放列表".into() } else { name.to_string() },
            created_at: now_secs,
            list: Vec::new(),
        };
        self.playlists.push(l);
        let idx = self.playlists.len() - 1;
        if !songs.is_empty() {
            // 上游走 `addToList(l.id, songs)`（按 id 去重）。
            let id = self.playlists[idx].id.clone();
            self.add_to_list(&id, songs);
        }
        idx
    }

    /// 上游 `addToList(id, songs)`：按 id 去重后追加，返回新增数量。
    pub fn add_to_list(&mut self, id: &str, songs: Vec<MusicInfo>) -> usize {
        let target = if id == "love" {
            Some(&mut self.liked)
        } else {
            self.playlists.iter_mut().find(|l| l.id == id)
        };
        let Some(l) = target else { return 0 };
        let before = l.list.len();
        for s in songs {
            if !l.list.iter().any(|x| x.id == s.id) {
                l.list.push(s);
            }
        }
        l.list.len() - before
    }

    /// 上游 `removeFromList(id, songIds)`。
    pub fn remove_from_list(&mut self, id: &str, song_ids: &[String]) {
        let target = if id == "love" {
            Some(&mut self.liked)
        } else {
            self.playlists.iter_mut().find(|l| l.id == id)
        };
        if let Some(l) = target {
            l.list.retain(|s| !song_ids.iter().any(|x| x == &s.id));
        }
    }

    /// 这个歌单是否已收藏（按 `id` 判；同 id 跨平台也不该重复）。
    pub fn is_fav(&self, id: &str) -> bool {
        self.favs.iter().any(|f| f.id == id)
    }

    /// 收藏 / 取消收藏一个歌单。返回 `true` 表示现在是**已收藏**。
    /// 收藏时插到最前（最近收藏的排最上面）。
    pub fn toggle_fav(&mut self, list: FavList, now_secs: u64) -> bool {
        if let Some(i) = self.favs.iter().position(|f| f.id == list.id) {
            self.favs.remove(i);
            false
        } else {
            let mut l = list;
            l.created_at = now_secs;
            self.favs.insert(0, l);
            true
        }
    }

    /// 从收藏里移除（按 id）。返回是否真的移除了。
    pub fn remove_fav(&mut self, id: &str) -> bool {
        let before = self.favs.len();
        self.favs.retain(|f| f.id != id);
        self.favs.len() != before
    }

    pub fn to_store(&self) -> serde_json::Value {
        let mut data = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(favs) = data["favs"].as_array_mut() {
            for (row, fav) in favs.iter_mut().zip(&self.favs) {
                row["id"] = stored_playlist_id(&fav.source, &fav.id).into();
            }
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_excludes_playlist_credential() {
        let mut lib = Library::default();
        lib.favs.push(FavList { source:"wy".into(), id:"123###private-fixture".into(), ..Default::default() });
        assert_eq!(lib.to_store()["favs"][0]["id"], "123");
        assert!(!crate::lib_transfer::export_library(&lib).contains("private-fixture"));
        assert_eq!(lib.favs[0].id, "123###private-fixture");
        assert_eq!(stored_playlist_id("local", "test###1"), "test###1");
    }

    fn song(id: &str) -> MusicInfo {
        MusicInfo::online("kw", id, format!("歌{id}"), "歌手")
    }

    fn ids(list: &[MusicInfo]) -> Vec<String> {
        list.iter().map(|s| s.id.clone()).collect()
    }

    #[test]
    fn add_recent_moves_to_front_and_dedupes() {
        let mut lib = Library::default();
        assert!(lib.add_recent(song("a")));
        assert!(lib.add_recent(song("b")));
        assert_eq!(ids(&lib.recent), ["kw_b", "kw_a"], "新歌插到最前");
        // 再播 a：提到最前，不产生重复
        assert!(lib.add_recent(song("a")));
        assert_eq!(ids(&lib.recent), ["kw_a", "kw_b"]);
        // 重播已在最前的 a：数据没变（不算脏）
        assert!(!lib.add_recent(song("a")));
    }

    #[test]
    fn add_recent_truncates_to_200() {
        let mut lib = Library::default();
        for i in 0..(RECENT_MAX + 25) {
            lib.add_recent(song(&format!("s{i}")));
        }
        assert_eq!(lib.recent.len(), RECENT_MAX);
        assert_eq!(lib.recent[0].id, format!("kw_s{}", RECENT_MAX + 24), "最新的在最前");
        assert_eq!(lib.recent[RECENT_MAX - 1].id, "kw_s25", "最老的 25 条被挤掉");
    }

    #[test]
    fn recent_except_skips_current_and_limits() {
        let mut lib = Library::default();
        for id in ["a", "b", "c", "d"] {
            lib.add_recent(song(id));
        }
        // recent = [d, c, b, a]
        let got: Vec<String> = lib.recent_except(Some("kw_c"), 20).into_iter().map(|s| s.id.clone()).collect();
        assert_eq!(got, ["kw_d", "kw_b", "kw_a"], "排除正在播的那首");
        let few: Vec<String> = lib.recent_except(None, 2).into_iter().map(|s| s.id.clone()).collect();
        assert_eq!(few, ["kw_d", "kw_c"]);
    }

    #[test]
    fn toggle_like_and_find_list() {
        let mut lib = Library::default();
        assert!(!lib.is_liked(&song("a")));
        assert!(lib.toggle_like(song("a")), "第一次是喜欢上");
        assert!(lib.is_liked(&song("a")));
        assert_eq!(ids(&lib.liked.list), ["kw_a"]);
        assert!(lib.toggle_like(song("b")));
        assert_eq!(ids(&lib.liked.list), ["kw_b", "kw_a"], "新喜欢的插到最前");
        assert!(!lib.toggle_like(song("b")), "再点一次是取消");
        assert_eq!(ids(&lib.liked.list), ["kw_a"]);
        assert_eq!(lib.find_list("love").map(|l| l.id.as_str()), Some("love"));
        assert!(lib.find_list("nope").is_none());
    }

    #[test]
    fn create_playlist_and_membership() {
        let mut lib = Library::default();
        let idx = lib.create_playlist("42", "  夜间  ", vec![song("a"), song("a"), song("b")], 1000);
        let pl = &lib.playlists[idx];
        assert_eq!(pl.id, "ul_42");
        assert_eq!(pl.name, "夜间", "名字要 trim");
        assert_eq!(pl.created_at, 1000);
        assert_eq!(ids(&pl.list), ["kw_a", "kw_b"], "建列表时就按 id 去重");
        // 空名字走缺省
        let i2 = lib.create_playlist("43", "   ", vec![], 2000);
        assert_eq!(lib.playlists[i2].name, "新建播放列表");
        // 追加去重
        let id = lib.playlists[idx].id.clone();
        assert_eq!(lib.add_to_list(&id, vec![song("b"), song("c")]), 1);
        assert_eq!(ids(&lib.playlists[idx].list), ["kw_a", "kw_b", "kw_c"]);
        // 删除
        lib.remove_from_list(&id, &["kw_b".to_string()]);
        assert_eq!(ids(&lib.playlists[idx].list), ["kw_a", "kw_c"]);
        // love 列表也能走同一套
        assert_eq!(lib.add_to_list("love", vec![song("z"), song("z")]), 1);
        assert_eq!(ids(&lib.liked.list), ["kw_z"]);
    }

    #[test]
    fn from_store_tolerates_partial_and_garbage() {
        // 完全空的存档：给一份默认值，不 panic
        let lib = Library::from_store(&serde_json::Value::Null, 7);
        assert_eq!(lib.liked.id, "love");
        assert_eq!(lib.liked.created_at, 7);
        assert!(lib.recent.is_empty());
        // 只有 recent 的旧存档
        let v = serde_json::json!({ "recent": [serde_json::to_value(song("a")).unwrap()] });
        let lib = Library::from_store(&v, 7);
        assert_eq!(ids(&lib.recent), ["kw_a"]);
        assert_eq!(lib.liked.id, "love", "缺的字段仍用缺省值");
        // 类型完全不对也不炸
        let lib = Library::from_store(&serde_json::json!({ "liked": 3, "recent": "x", "playlists": {} }), 7);
        assert!(lib.recent.is_empty() && lib.playlists.is_empty());
    }

    #[test]
    fn store_roundtrip_keeps_camel_case_shape() {
        let mut lib = Library::with_now(123);
        lib.add_recent(song("a"));
        lib.toggle_like(song("b"));
        lib.create_playlist("9", "单曲循环合集", vec![song("c")], 456);
        let v = lib.to_store();
        // 字段名要和上游 TS 的 JSON 一致，方便共用存档
        assert!(v["liked"]["createdAt"].as_u64() == Some(123), "createdAt 是 camelCase: {}", v["liked"]);
        assert_eq!(v["playlists"][0]["name"], "单曲循环合集");
        let back = Library::from_store(&v, 0);
        assert_eq!(ids(&back.recent), ["kw_a"]);
        assert_eq!(ids(&back.liked.list), ["kw_b"]);
        assert_eq!(ids(&back.playlists[0].list), ["kw_c"]);
    }

    fn fav(id: &str, name: &str) -> FavList {
        FavList {
            id: id.to_string(),
            name: name.to_string(),
            img: format!("https://x/{id}.jpg"),
            author: "某人".into(),
            play_count: "12.3万".into(),
            total: Some(34),
            desc: Some("简介".into()),
            source: "wy".into(),
            created_at: 0,
        }
    }

    #[test]
    fn toggle_fav_inserts_front_and_removes() {
        let mut lib = Library::default();
        assert!(!lib.is_fav("p1"));
        assert!(lib.toggle_fav(fav("p1", "歌单一"), 100), "第一次是收藏上");
        assert!(lib.is_fav("p1"));
        assert_eq!(lib.favs.len(), 1);
        assert_eq!(lib.favs[0].created_at, 100, "收藏时间由调用方写进结构体");
        assert!(lib.toggle_fav(fav("p2", "歌单二"), 200));
        assert_eq!(lib.favs[0].id, "p2", "最近收藏的排最前");
        assert!(!lib.toggle_fav(fav("p1", "歌单一"), 300), "再点一次是取消收藏");
        assert!(!lib.is_fav("p1"));
        assert_eq!(lib.favs.len(), 1);
        assert_eq!(lib.favs[0].id, "p2");
    }

    #[test]
    fn remove_fav_by_id() {
        let mut lib = Library::default();
        lib.toggle_fav(fav("p1", "一"), 1);
        lib.toggle_fav(fav("p2", "二"), 2);
        assert!(lib.remove_fav("p1"));
        assert_eq!(lib.favs.len(), 1);
        assert!(!lib.remove_fav("p1"), "再删一次是 no-op");
    }

    #[test]
    fn favs_roundtrip_and_old_store_without_favs() {
        let mut lib = Library::with_now(1);
        lib.toggle_fav(fav("p1", "收藏的歌单"), 555);
        let v = lib.to_store();
        assert_eq!(v["favs"][0]["createdAt"].as_u64(), Some(555), "camelCase 落盘");
        let back = Library::from_store(&v, 0);
        assert_eq!(back.favs.len(), 1);
        assert_eq!(back.favs[0].name, "收藏的歌单");
        assert_eq!(back.favs[0].total, Some(34));
        // 老存档（没有 favs 键）不该炸，收藏为空
        let old = Library::from_store(&serde_json::json!({ "recent": [], "liked": { "id": "love", "name": "我喜欢的音乐", "createdAt": 1, "list": [] } }), 0);
        assert!(old.favs.is_empty());
    }
}
