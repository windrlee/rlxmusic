// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! wy adapter. Ported from LX Music `src/renderer/utils/musicSdk/wy` (Apache-2.0).
//!
//! Every platform crate exposes exactly these functions; `lx-service` dispatches to them.

mod crypto;
mod lyric;
mod private_playlist;

use futures::future::try_join_all;
use lx_core::http::{post_form, ValueExt};
use lx_core::regex::Regex;
use lx_core::util::{format_play_count, format_play_time, join_singers, size_format};
use lx_core::*;
use std::future::Future;
use std::sync::LazyLock;

pub const SOURCE: &str = "wy";

const UA_LINUX: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/60.0.3112.90 Safari/537.36";
const EAPI_BATCH: &str = "https://interface.music.163.com/eapi/batch";
const EAPI_LYRIC: &str = "https://interface3.music.163.com/eapi/song/lyric/v1";
/// The search API returns at most 20 songs per page whatever `limit` asks for.
const SEARCH_PAGE_MAX: u32 = 20;
const SONGLIST_LIMIT: u32 = 30;
const SONGLIST_DETAIL_LIMIT: u32 = 1000;
const LEADERBOARD_LIMIT: u32 = 100_000;
/// Ids per `/v3/song/detail` request.
const DETAIL_CHUNK: usize = 500;

// ---------------------------------------------------------------- requests

async fn weapi_post(path: &str, data: &Value) -> Result<Value> {
    let (params, enc) = crypto::weapi(&data.to_string());
    let url = format!("https://music.163.com/weapi{path}");
    post_form(
        &url,
        &[("params", &params), ("encSecKey", &enc)],
        &[("User-Agent", UA_LINUX), ("Origin", "https://music.163.com"), ("Referer", "https://music.163.com/")],
    )
    .await
}

async fn eapi_post(endpoint: &str, path: &str, data: &Value, cookie: Option<&str>) -> Result<Value> {
    let params = crypto::eapi(path, &data.to_string());
    let mut hdrs = vec![("User-Agent", UA_LINUX), ("Origin", "https://music.163.com")];
    if let Some(c) = cookie {
        if c != "MUSIC_U=" {
            if endpoint != EAPI_BATCH || path != "/api/v3/playlist/detail" {
                bail!("Unexpected playlist credential target");
            }
            return private_playlist::fetch(&params, c).await;
        }
        hdrs.push(("Cookie", c));
    }
    post_form(endpoint, &[("params", &params)], &hdrs).await
}

/// Fails unless the body has `code: 200`.
fn ok_body(body: Value, what: &str) -> Result<Value> {
    match body.u("code") {
        200 => Ok(body),
        code => bail!("wy {what}: code {code}"),
    }
}

/// LX retries most wy calls a few times; the API fails intermittently.
async fn retry<T, F, Fut>(tries: u32, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let mut last = anyhow!("no attempt");
    for _ in 0..tries.max(1) {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => last = e,
        }
    }
    Err(last)
}

// ---------------------------------------------------------------- songs

fn https(url: &str) -> String {
    match url.strip_prefix("http://") {
        Some(rest) if rest.contains(".music.126.net") => format!("https://{rest}"),
        _ => url.to_string(),
    }
}

/// One song object (`/v3/song/detail`, playlist `tracks`, search `simpleSongData`) -> MusicInfo.
/// Quality ladder follows LX: hires -> flac24bit, maxbr 999000 -> flac, 320000 -> 320k, 128000/192000 -> 128k.
fn to_music_info(item: &Value, privilege: Option<&Value>) -> Option<MusicInfo> {
    let song_id = item.s("id");
    if song_id.is_empty() {
        return None;
    }
    let al = &item["al"];
    let (name, singer, album) = match item.get("pc").filter(|p| p.is_object()) {
        // Cloud-disk uploads carry their own tags.
        Some(pc) => (pc.s("sn"), pc.s("ar"), pc.s("alb")),
        None => {
            let names = item["ar"].as_array().map(|a| a.iter().map(|x| x.s("name")).collect::<Vec<_>>()).unwrap_or_default();
            (item.s("name"), join_singers(names), al.s("name"))
        }
    };
    let mut m = MusicInfo::online(SOURCE, song_id, name, singer);
    let dt = item.u("dt") / 1000;
    m.interval = (dt > 0).then(|| format_play_time(dt));
    m.meta.album_name = album;
    m.meta.album_id = Some(al.s("id")).filter(|s| !s.is_empty() && s != "0");
    m.meta.pic_url = Some(https(&al.s("picUrl"))).filter(|s| !s.is_empty());

    if let Some(p) = privilege {
        let size = |k: &str| item.get(k).filter(|v| v.is_object()).map(|v| size_format(v.u("size")));
        let maxbr = p.u("maxbr");
        if maxbr >= 128_000 {
            m.push_quality("128k", size("l"), None);
        }
        if maxbr >= 320_000 {
            m.push_quality("320k", size("h"), None);
        }
        if maxbr >= 999_000 {
            m.push_quality("flac", size("sq"), None);
        }
        if p.s("maxBrLevel") == "hires" {
            m.push_quality("flac24bit", size("hr"), None);
        }
    }
    Some(m)
}

/// Pairs `songs` with `privileges` by index, falling back to id lookup (LX `filterList`).
/// Songs without a privilege entry are dropped, as in LX.
/// `offset` is the index of `songs[0]` in the full list `privileges` belongs to.
fn songs_with_privileges(songs: &[Value], privileges: &[Value], offset: usize) -> Vec<MusicInfo> {
    songs
        .iter()
        .enumerate()
        .filter_map(|(i, song)| {
            let id = song.s("id");
            let p = privileges.get(offset + i).filter(|p| p.s("id") == id).or_else(|| privileges.iter().find(|p| p.s("id") == id))?;
            to_music_info(song, Some(p))
        })
        .collect()
}

/// `/weapi/v3/song/detail` for any number of ids (batched).
async fn song_details(ids: &[String]) -> Result<Vec<MusicInfo>> {
    let chunks = ids.chunks(DETAIL_CHUNK).map(|chunk| async move {
        let nums: Vec<u64> = chunk.iter().filter_map(|id| id.parse().ok()).collect();
        let c = serde_json::to_string(&nums.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>())?;
        let ids = serde_json::to_string(&nums)?;
        let data = json!({ "c": c, "ids": ids });
        let body = retry(3, || weapi_post("/v3/song/detail", &data)).await?;
        let body = ok_body(body, "song detail")?;
        let empty = vec![];
        let songs = body["songs"].as_array().unwrap_or(&empty);
        let privileges = body["privileges"].as_array().unwrap_or(&empty);
        Ok::<_, Error>(songs_with_privileges(songs, privileges, 0))
    });
    Ok(try_join_all(chunks).await?.into_iter().flatten().collect())
}

// ---------------------------------------------------------------- search

/// Song search. `page` starts at 1.
pub async fn search(keyword: &str, page: u32, limit: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let limit = if limit == 0 { SEARCH_PAGE_MAX } else { limit.min(SEARCH_PAGE_MAX) };
    let data = json!({
        "keyword": keyword,
        "needCorrect": "1",
        "channel": "typing",
        "offset": limit * (page - 1),
        "scene": "normal",
        "total": page == 1,
        "limit": limit,
    });
    let primary = eapi_post(EAPI_BATCH, "/api/search/song/list/page", &data, None)
        .await.and_then(|v| ok_body(v, "search")).and_then(|v| search_rows(&v));
    let (list, total) = match primary {
        Ok(rows) => rows,
        Err(first) => {
            // Same catalogue as playlist search, with the song type and original page offset.
            let query = json!({"s":keyword,"type":1,"limit":limit,"total":page==1,"offset":data["offset"]});
            let alternate = eapi_post(EAPI_BATCH, "/api/cloudsearch/pc", &query, None)
                .await.and_then(|v| ok_body(v, "catalogue search")).and_then(|v| search_rows(&v));
            alternate.with_context(|| format!("WY primary search failed ({first})"))?
        }
    };
    Ok(SearchResult { list, all_page: total.div_ceil(limit as u64) as u32, total, limit, source: SOURCE.into() })
}

fn search_rows(body: &Value) -> Result<(Vec<MusicInfo>, u64)> {
    let (items, total, nested) = if let Some(rows) = body["data"]["resources"].as_array() {
        (rows, body["data"].u("totalCount"), true)
    } else if let Some(rows) = body["result"]["songs"].as_array() {
        (rows, body["result"].u("songCount"), false)
    } else if body["result"]["songCount"].as_u64() == Some(0) || body["data"]["totalCount"].as_u64() == Some(0) {
        return Ok((vec![], 0));
    } else {
        bail!("WY search payload missing song collection");
    };
    let list: Vec<_> = items.iter().filter_map(|row| {
        let song = if nested { &row["baseInfo"]["simpleSongData"] } else { row };
        to_music_info(song, song.get("privilege").filter(|p| p.is_object()))
    }).collect();
    if !items.is_empty() && list.is_empty() { bail!("WY search payload missing song identifiers"); }
    Ok((list, total))
}

#[test]
fn search_accepts_both_catalogue_shapes() {
    let item = json!({"id":42,"name":"example","ar":[{"name":"artist"}],"privilege":{"maxbr":320000}});
    for body in [json!({"data":{"totalCount":17,"resources":[{"baseInfo":{"simpleSongData":item}}]}}),
                 json!({"result":{"songCount":17,"songs":[item]}})] {
        let (rows,total) = search_rows(&body).unwrap();
        assert_eq!(total,17);
        assert_eq!(rows[0].meta.song_id,"42");
        assert_eq!(rows[0].singer,"artist");
    }
    assert!(search_rows(&json!({"data":{}})).is_err());
    assert!(search_rows(&json!({"result":{"songCount":0}})).unwrap().0.is_empty());
}

/// Song identifiers from the existing web suggestions endpoint, for comment lookup only.
pub async fn comment_suggestions(keyword: &str) -> Result<Vec<MusicInfo>> {
    let body = ok_body(weapi_post("/search/suggest/web", &json!({ "s": keyword })).await?, "comment suggestions")?;
    Ok(body["result"]["songs"].as_array().into_iter().flatten().filter_map(|s| {
        to_music_info(&json!({
            "id": s["id"], "name": s["name"], "ar": s["artists"],
            "al": s["album"], "dt": s["duration"]
        }), None)
    }).collect())
}

/// Search box suggestions (`name - singer`).
pub async fn tip_search(keyword: &str) -> Result<Vec<String>> {
    let body = ok_body(weapi_post("/search/suggest/web", &json!({ "s": keyword })).await?, "tip search")?;
    Ok(body["result"]["songs"]
        .as_array()
        .map(|songs| {
            songs
                .iter()
                .map(|s| {
                    let artists = s["artists"].as_array().map(|a| a.iter().map(|x| x.s("name")).collect::<Vec<_>>()).unwrap_or_default();
                    format!("{} - {}", s.s("name"), join_singers(artists))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Hot search keywords.
pub async fn hot_search() -> Result<Vec<String>> {
    let body = retry(3, || async {
        ok_body(eapi_post(EAPI_BATCH, "/api/search/chart/detail", &json!({ "id": "HOT_SEARCH_SONG#@#" }), None).await?, "hot search")
    })
    .await?;
    Ok(body["data"]["itemList"]
        .as_array()
        .map(|a| a.iter().map(|i| i.s("searchWord")).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default())
}

// ---------------------------------------------------------------- lyric / pic

/// Lyrics for a song from this platform.
pub async fn lyric(info: &MusicInfo) -> Result<LyricInfo> {
    let id = &info.meta.song_id;
    let data = json!({ "id": id, "cp": false, "tv": 0, "lv": 0, "rv": 0, "kv": 0, "yv": 0, "ytv": 0, "yrv": 0 });
    let body = ok_body(eapi_post(EAPI_LYRIC, "/api/song/lyric/v1", &data, None).await?, "lyric")?;
    if body["lrc"]["lyric"].as_str().unwrap_or("").is_empty() {
        bail!("wy lyric: no lyric");
    }
    let p = lyric::from_body(&body);
    if p.lyric.trim().is_empty() {
        bail!("wy lyric: empty lyric");
    }
    let keep = |s: String| Some(s).filter(|s| lyric::has_text(s));
    Ok(LyricInfo {
        lyric: p.lyric,
        tlyric: keep(p.tlyric),
        rlyric: keep(p.rlyric),
        lxlyric: Some(p.lxlyric).filter(|s| !s.is_empty()),
    })
}

/// Cover URL when `info.meta.pic_url` is empty (album art from song detail, original size).
pub async fn pic(info: &MusicInfo) -> Result<Option<String>> {
    if let Some(url) = info.meta.pic_url.as_deref().filter(|u| !u.is_empty()) {
        return Ok(Some(url.to_string()));
    }
    let id: u64 = info.meta.song_id.parse().with_context(|| format!("wy pic: bad song id {:?}", info.meta.song_id))?;
    let body = weapi_post("/v3/song/detail", &json!({ "c": format!("[{{\"id\":{id}}}]"), "ids": format!("[{id}]") })).await?;
    let body = ok_body(body, "song detail")?;
    Ok(Some(https(&body["songs"][0]["al"].s("picUrl"))).filter(|s| !s.is_empty()))
}

/// Rewrites a cover URL from this platform's CDN to about `px`×`px` when the CDN
/// supports sizing (the UI asks for ~600 px artwork); otherwise returns it unchanged.
pub fn resize_pic(url: &str, px: u32) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    let host = base.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("");
    if !host.ends_with(".music.126.net") {
        return url.to_string();
    }
    format!("{}?param={px}y{px}", https(base))
}

// ---------------------------------------------------------------- leaderboards

/// LX's static chart list, used when `/weapi/toplist` fails.
const TOP_LIST: &[(&str, &str)] = &[
    ("19723756", "飙升榜"), ("3779629", "新歌榜"), ("2884035", "原创榜"), ("3778678", "热歌榜"),
    ("991319590", "说唱榜"), ("71384707", "古典榜"), ("1978921795", "电音榜"), ("5453912201", "黑胶VIP爱听榜"),
    ("71385702", "ACG榜"), ("745956260", "韩语榜"), ("10520166", "国电榜"), ("180106", "UK排行榜周榜"),
    ("60198", "美国Billboard榜"), ("3812895", "Beatport全球电子舞曲榜"), ("21845217", "KTV唛榜"), ("60131", "日本Oricon榜"),
    ("2809513713", "欧美热歌榜"), ("2809577409", "欧美新歌榜"), ("27135204", "法国 NRJ Vos Hits 周榜"), ("3001835560", "ACG动画榜"),
    ("3001795926", "ACG游戏榜"), ("3001890046", "ACG VOCALOID榜"), ("3112516681", "中国新乡村音乐排行榜"), ("5059644681", "日语榜"),
    ("5059633707", "摇滚榜"), ("5059642708", "国风榜"), ("5338990334", "潜力爆款榜"), ("5059661515", "民谣榜"),
    ("6688069460", "听歌识曲榜"), ("6723173524", "网络热歌榜"), ("6732051320", "俄语榜"), ("6732014811", "越南语榜"),
    ("6886768100", "中文DJ榜"), ("6939992364", "俄罗斯top hit流行音乐榜"), ("7095271308", "泰语榜"), ("7356827205", "BEAT排行榜"),
    ("7603212484", "LOOK直播歌曲榜"), ("7775163417", "赏音榜"), ("7785123708", "黑胶VIP新歌榜"), ("7785066739", "黑胶VIP热歌榜"),
    ("7785091694", "黑胶VIP爱搜榜"),
];

fn board(bangid: String, name: String, pic: Option<String>) -> BoardItem {
    BoardItem { id: format!("wy__{bangid}"), name, bangid, pic }
}

/// All charts of this platform, live from `/weapi/toplist` (with covers); LX's static list on failure.
pub async fn leaderboards() -> Result<Vec<BoardItem>> {
    let live = async {
        let body = ok_body(weapi_post("/toplist", &json!({})).await?, "toplist")?;
        let list: Vec<BoardItem> = body["list"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|b| !b.s("id").is_empty())
                    .map(|b| board(b.s("id"), b.s("name"), Some(https(&b.s("coverImgUrl"))).filter(|s| !s.is_empty())))
                    .collect()
            })
            .unwrap_or_default();
        if list.is_empty() {
            bail!("wy toplist: empty");
        }
        Ok::<_, Error>(list)
    };
    Ok(live.await.unwrap_or_else(|_| TOP_LIST.iter().map(|(id, name)| board(id.to_string(), name.to_string(), None)).collect()))
}

/// Playlist search (eapi `/api/cloudsearch/pc`, `type: 1000`). `page` starts at 1.
pub async fn songlist_search(keyword: &str, page: u32, limit: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let limit = if limit == 0 { SONGLIST_LIMIT } else { limit.min(50) };
    let data = json!({
        "s": keyword,
        "type": 1000, // 1 song / 10 album / 100 singer / 1000 playlist / 1002 user
        "limit": limit,
        "total": page == 1,
        "offset": limit * (page - 1),
    });
    let body = retry(3, || async {
        ok_body(eapi_post(EAPI_BATCH, "/api/cloudsearch/pc", &data, None).await?, "playlist search")
    })
    .await?;
    let total = body["result"].u("playlistCount");
    let list: Vec<SongListItem> = body["result"]["playlists"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|p| p.s("id") != "")
                .map(|p| SongListItem {
                    id: p.s("id"),
                    name: p.s("name"),
                    img: https(&p.s("coverImgUrl")),
                    author: p["creator"].s("nickname"),
                    play_count: format_play_count(p.u("playCount")),
                    desc: Some(p.s("description")).filter(|s| !s.is_empty()),
                    total: Some(p.u("trackCount")).filter(|&t| t > 0),
                    time: None,
                    source: SOURCE.into(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SongListPage { list, total, page, limit, source: SOURCE.into() })
}

/// Raw playlist body: `playlist.{trackIds,tracks,…}` + `privileges`.
async fn playlist_raw(id: &str, eapi: bool, cookie: Option<&str>) -> Result<Value> {
    retry(3, || async {
        let body = if eapi {
            let data = json!({ "id": id, "n": 100_000, "s": 8 });
            eapi_post(EAPI_BATCH, "/api/v3/playlist/detail", &data, Some(cookie.unwrap_or("MUSIC_U="))).await?
        } else {
            weapi_post("/v3/playlist/detail", &json!({ "id": id, "n": 100_000, "p": 1 })).await?
        };
        let body = ok_body(body, "playlist detail")?;
        if !body["playlist"]["trackIds"].is_array() {
            bail!("wy playlist detail: no trackIds");
        }
        Ok(body)
    })
    .await
}

/// Songs `[start, end)` of a playlist body: from its own tracks when complete, else via song detail.
async fn playlist_songs(body: &Value, start: usize, end: usize) -> Result<Vec<MusicInfo>> {
    let empty = vec![];
    let pl = &body["playlist"];
    let track_ids = pl["trackIds"].as_array().unwrap_or(&empty);
    let tracks = pl["tracks"].as_array().unwrap_or(&empty);
    let privileges = body["privileges"].as_array().unwrap_or(&empty);
    let (start, end) = (start.min(track_ids.len()), end.min(track_ids.len()));
    if tracks.len() == track_ids.len() && privileges.len() == track_ids.len() {
        return Ok(songs_with_privileges(&tracks[start..end], privileges, start));
    }
    let ids: Vec<String> = track_ids[start..end].iter().map(|t| t.s("id")).collect();
    song_details(&ids).await
}

/// Songs of one chart (all of them on page 1; charts are not paged).
pub async fn leaderboard_list(bangid: &str, page: u32) -> Result<BoardListResult> {
    let page = page.max(1);
    let body = playlist_raw(bangid, false, None).await?;
    let list = if page == 1 { playlist_songs(&body, 0, usize::MAX).await? } else { vec![] };
    let total = body["playlist"]["trackIds"].as_array().map_or(0, |a| a.len()) as u64;
    Ok(BoardListResult { list, total, limit: LEADERBOARD_LIMIT, page, source: SOURCE.into() })
}

// ---------------------------------------------------------------- song lists

/// Sort options of the playlist square. LX only offers 最热 (its 最新 is commented out upstream).
pub fn songlist_sorts() -> Vec<SongListSort> {
    vec![SongListSort { id: "hot".into(), name: "最热".into() }]
}

/// Tag groups of the playlist square.
pub async fn songlist_tags() -> Result<TagsResult> {
    let (cat, hot) = tokio::join!(
        retry(3, || async { ok_body(weapi_post("/playlist/catalogue", &json!({})).await?, "playlist catalogue") }),
        retry(3, || async { ok_body(weapi_post("/playlist/hottags", &json!({})).await?, "playlist hottags") }),
    );
    let cat = cat?;
    let tag = |name: String| Tag { id: name.clone(), name };
    let empty = vec![];
    let sub = cat["sub"].as_array().unwrap_or(&empty);
    let mut keys: Vec<(&String, &Value)> = cat["categories"].as_object().map(|o| o.iter().collect()).unwrap_or_default();
    keys.sort_by_key(|(k, _)| k.parse::<u32>().unwrap_or(u32::MAX));
    let tags = keys
        .into_iter()
        .map(|(key, name)| TagGroup {
            name: name.as_str().unwrap_or_default().to_string(),
            list: sub.iter().filter(|s| s.s("category") == *key).map(|s| tag(s.s("name"))).collect(),
        })
        .collect();
    let hot_tag = hot
        .ok()
        .and_then(|h| h["tags"].as_array().map(|a| a.iter().map(|t| tag(t["playlistTag"].s("name"))).filter(|t| !t.id.is_empty()).collect()))
        .unwrap_or_default();
    Ok(TagsResult { hot_tag, tags, source: SOURCE.into() })
}

fn date_ymd(ms: u64) -> Option<String> {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms as i64).single().map(|d| d.format("%Y-%m-%d").to_string())
}

/// Playlist cards. Empty `tag_id` means all. `page` starts at 1. 30 per page.
pub async fn songlist_list(sort_id: &str, tag_id: &str, page: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let data = json!({
        "cat": if tag_id.is_empty() { "全部" } else { tag_id },
        "order": if sort_id.is_empty() { "hot" } else { sort_id },
        "limit": SONGLIST_LIMIT,
        "offset": SONGLIST_LIMIT * (page - 1),
        "total": true,
    });
    let body = retry(3, || async { ok_body(weapi_post("/playlist/list", &data).await?, "playlist list") }).await?;
    let list = body["playlists"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|p| SongListItem {
                    id: p.s("id"),
                    name: p.s("name"),
                    img: https(&p.s("coverImgUrl")),
                    author: p["creator"].s("nickname"),
                    play_count: format_play_count(p.u("playCount")),
                    desc: Some(p.s("description")).filter(|s| !s.is_empty()),
                    total: p.get("trackCount").map(|_| p.u("trackCount")),
                    time: Some(p.u("createTime")).filter(|t| *t > 0).and_then(date_ymd),
                    source: SOURCE.into(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SongListPage { list, total: body.u("total"), page, limit: SONGLIST_LIMIT, source: SOURCE.into() })
}

static LINK_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^.+(?:\?|&)id=(\d+)(?:&.*$|#.*$|$)").expect("regex"));
static LINK_ID2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^.+/playlist/(\d+)/\d+/.+$").expect("regex"));

fn id_from_link(url: &str) -> Option<String> {
    LINK_ID.captures(url).or_else(|| LINK_ID2.captures(url)).map(|c| c[1].to_string())
}

/// LX `getListId`: plain id, share link (short links are followed), or `link###MUSIC_U-token`.
async fn resolve_list_id(raw: &str) -> Result<(String, Option<String>)> {
    let (id, cookie) = match raw.split_once("###") {
        Some((id, token)) => (id.trim(), Some(private_playlist::credential(token)?)),
        None => (raw.trim(), None),
    };
    if !id.contains(['?', '&', ':', '/']) {
        return Ok((id.to_string(), cookie));
    }
    if let Some(id) = id_from_link(id) {
        return Ok((id, cookie));
    }
    let resp = lx_core::public_net::share_link(id)?.send().await.map_err(|e| e.without_url()).context("WY playlist link")?;
    let final_url = resp.url().to_string();
    let id = id_from_link(&final_url).context("WY playlist id missing")?;
    Ok((id, cookie))
}

/// Playlist detail with its songs, 1000 per page. `id` may also be a share link.
pub async fn songlist_detail(id: &str, page: u32) -> Result<SongListDetail> {
    let page = page.max(1);
    let (id, cookie) = resolve_list_id(id).await?;
    let body = playlist_raw(&id, true, cookie.as_deref()).await?;
    let limit = SONGLIST_DETAIL_LIMIT as usize;
    let start = (page as usize - 1) * limit;
    let list = playlist_songs(&body, start, start + limit).await?;
    let pl = &body["playlist"];
    Ok(SongListDetail {
        list,
        page,
        limit: SONGLIST_DETAIL_LIMIT,
        total: pl["trackIds"].as_array().map_or(0, |a| a.len()) as u64,
        source: SOURCE.into(),
        info: SongListInfo {
            name: pl.s("name"),
            img: https(&pl.s("coverImgUrl")),
            desc: Some(pl.s("description")).filter(|s| !s.is_empty()),
            author: pl["creator"].s("nickname"),
            play_count: format_play_count(pl.u("playCount")),
        },
    })
}

// ---------------------------------------------------------------- comments

/// 热门评论 + 最新评论（上游 `wy/comment.js` 两个接口）。
///
/// - 热评：`/weapi/v1/resource/hotcomments/R_SO_4_{id}`（`limit`/`offset`/`beforeTime`）
/// - 最新：`/weapi/comment/resource/comments/get`（游标分页，`orderType: 1` = 按时间倒序）
///
/// 两个都靠 `rid = R_SO_4_{songmid}`；不登录也能拿热评前若干条。
pub async fn comments(info: &MusicInfo, limit: u32) -> Result<CommentResult> {
    comments_page(info, limit, 0).await
}

/// 带翻页偏移的版本（`offset` = 已加载条数；热评用 offset，最新用游标）。
pub async fn comments_page(info: &MusicInfo, limit: u32, offset: u32) -> Result<CommentResult> {
    let id = info.meta.song_id.clone();
    let rid = format!("R_SO_4_{id}");
    let limit = limit.clamp(1, 50);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    // 热评（游标接口，无需登录就能拿前 100 条）
    let (hot_p, hot_e) = crypto::weapi(&json!({
        "rid": rid,
        "limit": limit,
        "offset": offset,
        "beforeTime": now_ms.to_string(),
    })
    .to_string());
    let hot_url = format!("https://music.163.com/weapi/v1/resource/hotcomments/{rid}");
    let hot = post_form(
        &hot_url,
        &[("params", &hot_p), ("encSecKey", &hot_e)],
        &[("User-Agent", UA_LINUX), ("Origin", "https://music.163.com"), ("Referer", "https://music.163.com/")],
    )
    .await
    .and_then(|b| ok_body(b, "hot comments"))
    .map(|b| parse_comments(&b["hotComments"], b["total"].as_u64().unwrap_or(0)))
    .unwrap_or((Vec::new(), 0));

    // 最新（游标分页，orderType=1 = 时间倒序；cursor 用 now_ms）
    let (new_p, new_e) = crypto::weapi(&json!({
        "cursor": now_ms.to_string(),
        "offset": offset,
        "orderType": 1,
        "pageNo": 1,
        "pageSize": limit,
        "rid": rid,
        "threadId": rid,
    })
    .to_string());
    let new_url = "https://music.163.com/weapi/comment/resource/comments/get";
    let new = post_form(
        new_url,
        &[("params", &new_p), ("encSecKey", &new_e)],
        &[("User-Agent", UA_LINUX), ("Origin", "https://music.163.com"), ("Referer", "https://music.163.com/")],
    )
    .await
    .and_then(|b| ok_body(b, "new comments"))
    .map(|b| parse_comments(&b["data"]["comments"], b["data"]["totalCount"].as_u64().unwrap_or(0)))
    .unwrap_or((Vec::new(), 0));

    if hot.0.is_empty() && new.0.is_empty() {
        bail!("wy comments: 没有拿到评论（可能未登录/接口变动）");
    }
    Ok(CommentResult {
        hot: hot.0,
        new: new.0,
        hot_total: hot.1,
        new_total: new.1,
    })
}

/// 把 `comment` 数组解析成 `(Vec<Comment>, total)`。
fn parse_comments(list: &Value, total: u64) -> (Vec<Comment>, u64) {
    let items: Vec<Comment> = list
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let text = c.s("content");
                    if text.is_empty() {
                        return None;
                    }
                    // 上游 filterComment：time 可能给毫秒（13 位），统一成秒
                    let raw_time = c.u("time");
                    let time = if raw_time > 1_000_000_000_000 { raw_time / 1000 } else { raw_time };
                    let user = &c["user"];
                    Some(Comment {
                        id: c.s("commentId"),
                        text,
                        user_name: user.s("nickname"),
                        avatar: user.s("avatarUrl"),
                        liked_count: c.u("likedCount"),
                        time,
                        reply_count: c.u("beReplied").max(c["beReplied"].as_array().map(|a| a.len() as u64).unwrap_or(0)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (items, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize() {
        let u = "http://p2.music.126.net/RfguLkQJ8aMVkiIaxdy70Q==/109951170483263672.jpg";
        assert_eq!(resize_pic(u, 600), "https://p2.music.126.net/RfguLkQJ8aMVkiIaxdy70Q==/109951170483263672.jpg?param=600y600");
        assert_eq!(resize_pic(&format!("{u}?param=200y200"), 300), resize_pic(u, 300));
        assert_eq!(resize_pic("https://y.qq.com/a.jpg", 600), "https://y.qq.com/a.jpg");
    }

    #[test]
    fn link_ids() {
        assert_eq!(id_from_link("https://music.163.com/#/playlist?id=3778678").as_deref(), Some("3778678"));
        assert_eq!(id_from_link("https://music.163.com/playlist?id=123&userid=9").as_deref(), Some("123"));
        assert_eq!(id_from_link("https://y.music.163.com/m/playlist/123/456/x").as_deref(), Some("123"));
    }
}

#[test]
fn platform_message_is_not_reflected() {
    let error = ok_body(lx_core::json!({"code":403,"message":"private-fixture"}),"playlist").unwrap_err();
    let text=format!("{error:#}");
    assert!(text.contains("403") && !text.contains("private-fixture"));
}
