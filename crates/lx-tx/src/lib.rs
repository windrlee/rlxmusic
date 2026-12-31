// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! tx adapter. Ported from LX Music `src/renderer/utils/musicSdk/tx` (Apache-2.0).
//!
//! Every platform crate exposes exactly these functions; `lx-service` dispatches to them.

mod lyric;
mod qrc;

pub use qrc::decode_qrc;

use base64::Engine;
use lx_core::http::{client, get_json, get_text, parse_json_loose, post_form, post_json, ValueExt};
use lx_core::regex::Regex;
use lx_core::util::{decode_name, format_play_count, format_play_time, join_singers, size_format};
use lx_core::*;
use once_cell::sync::Lazy;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::Mutex;

pub const SOURCE: &str = "tx";

const MUSICU: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
const MUSICU_GET: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg?loginUin=0&hostUin=0&format=json&inCharset=utf-8&outCharset=utf-8&notice=0&platform=wk_v15.json&needNewCode=0&data=";
const UA_IE9: &str = "Mozilla/5.0 (compatible; MSIE 9.0; Windows NT 6.1; WOW64; Trident/5.0)";
const LIST_LIMIT: u32 = 36;
const BOARD_LIMIT: u32 = 300;

// ---------------------------------------------------------------- signing

/// `zzc` request signature (LX `tx/utils/crypto.js`).
fn zzc_sign(text: &str) -> String {
    const P1: [usize; 8] = [23, 14, 6, 36, 16, 40, 7, 19];
    const P2: [usize; 8] = [16, 1, 32, 12, 19, 27, 8, 5];
    const SCRAMBLE: [u8; 20] = [89, 39, 179, 150, 218, 82, 58, 252, 177, 52, 186, 123, 120, 64, 242, 133, 143, 161, 121, 179];
    let digest = Sha1::digest(text.as_bytes());
    let hash = hex::encode(digest);
    // Index 40 is past the 40-char hash; JS yields `undefined`, which joins as "".
    let pick = |idx: &[usize]| idx.iter().filter_map(|&i| hash.get(i..i + 1)).collect::<String>();
    let part3: Vec<u8> = SCRAMBLE.iter().zip(digest.iter()).map(|(s, h)| s ^ h).collect();
    let b64: String = base64::engine::general_purpose::STANDARD
        .encode(part3)
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '+' | '='))
        .collect();
    format!("zzc{}{b64}{}", pick(&P1), pick(&P2)).to_lowercase()
}

/// POST to the signed `musics.fcg` endpoint; the signature covers the exact body text.
async fn signed_request(data: &Value) -> Result<Value> {
    let body = serde_json::to_string(data)?;
    let url = format!("https://u.y.qq.com/cgi-bin/musics.fcg?sign={}", zzc_sign(&body));
    let text = client()
        .post(&url)
        .header("User-Agent", "QQMusic 14090508(android 12)")
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .context("tx signed request")?
        .text()
        .await?;
    parse_json_loose(&text).context("tx signed request: bad JSON")
}

/// GET `musicu.fcg?data=<json>` (used by the playlist square); retries until `code == 0`.
async fn musicu_get(data: &Value) -> Result<Value> {
    let url = format!("{MUSICU_GET}{}", urlencoding::encode(&data.to_string()));
    let mut last_err = anyhow!("tx musicu GET failed");
    for _ in 0..3 {
        match get_json(&url, &[]).await {
            Ok(v) if code_ok(&v) => return Ok(v),
            Ok(v) => last_err = anyhow!("tx musicu GET: code {}", v["code"]),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

fn code_ok(v: &Value) -> bool {
    v.get("code").and_then(Value::as_i64) == Some(0)
}

// ---------------------------------------------------------------- songs

/// Song object from search / chart / playlist APIs -> `MusicInfo`.
fn to_music_info(item: &Value) -> Option<MusicInfo> {
    let mid = item.s("mid");
    if mid.is_empty() {
        return None;
    }
    let singers = item["singer"].as_array().map(Vec::as_slice).unwrap_or_default();
    let singer = join_singers(singers.iter().map(|s| s.s("name")));
    let mut m = MusicInfo::online(SOURCE, mid, item.s("title"), singer);
    let secs = item.u("interval");
    m.interval = (secs > 0).then(|| format_play_time(secs));

    let album = &item["album"];
    let (album_mid, album_name) = (album.s("mid"), album.s("name"));
    m.meta.pic_url = if !album_mid.is_empty() && album_name != "空" && !album_name.is_empty() {
        Some(album_pic(&album_mid))
    } else {
        singers.first().map(|s| s.s("mid")).filter(|s| !s.is_empty()).map(|s| singer_pic(&s))
    };
    m.meta.album_name = album_name;
    m.meta.album_id = Some(album_mid.clone());
    m.meta.album_mid = Some(album_mid);
    m.meta.tx_id = item["id"].as_i64();

    let file = &item["file"];
    let media_mid = file.s("media_mid");
    m.meta.str_media_mid = (!media_mid.is_empty()).then_some(media_mid);
    for (key, ty) in [("size_128mp3", "128k"), ("size_320mp3", "320k"), ("size_flac", "flac"), ("size_hires", "flac24bit")] {
        let size = file.u(key);
        if size != 0 {
            m.push_quality(ty, Some(size_format(size)), None);
        }
    }
    Some(m)
}

fn to_music_list(list: &Value) -> Vec<MusicInfo> {
    list.as_array().map(|a| a.iter().filter_map(to_music_info).collect()).unwrap_or_default()
}

fn album_pic(album_mid: &str) -> String {
    format!("https://y.gtimg.cn/music/photo_new/T002R500x500M000{album_mid}.jpg")
}

fn singer_pic(singer_mid: &str) -> String {
    format!("https://y.gtimg.cn/music/photo_new/T001R500x500M000{singer_mid}.jpg")
}

/// `music.pf_song_detail_svr` track info for a songmid (LX `tx/musicInfo.js`).
async fn song_detail(songmid: &str) -> Result<Value> {
    let body = json!({
        "comm": { "ct": "19", "cv": "1859", "uin": "0" },
        "req": {
            "module": "music.pf_song_detail_svr",
            "method": "get_song_detail_yqq",
            "param": { "song_type": 0, "song_mid": songmid },
        },
    });
    let resp = post_json(MUSICU, &body, &[("User-Agent", UA_IE9)]).await?;
    if !code_ok(&resp) || !code_ok(&resp["req"]) {
        bail!("tx song detail failed");
    }
    Ok(resp["req"]["data"]["track_info"].clone())
}

// ---------------------------------------------------------------- search

fn search_id() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let guid: String = (0..32).map(|_| format!("{:X}", rng.gen_range(0..16u8))).collect();
    format!("{guid}{:05}", rng.gen_range(0..100_000u32))
}

/// Song search. `page` starts at 1.
pub async fn search(keyword: &str, page: u32, limit: u32) -> Result<SearchResult> {
    let page = page.max(1);
    let limit = if limit == 0 { 50 } else { limit };
    let mut last_err = anyhow!("tx search failed");
    for (attempt, delay) in [0, 200, 500, 1000].into_iter().enumerate() {
        if delay != 0 {
            lx_core::tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        let data = json!({
            "comm": {
                "_channelid": "0", "_os_version": "6.2.9200-2", "ct": "19", "cv": "2151",
                "guid": "0", "patch": "118",
                "psrf_access_token_expiresAt": 0, "psrf_qqaccess_token": "", "psrf_qqopenid": "", "psrf_qqunionid": "",
                "tmeAppID": "qqmusic", "tmeLoginType": 0, "uin": "0", "wid": "0",
            },
            "music.search.SearchCgiService": {
                "module": "music.search.SearchCgiService",
                "method": "DoSearchForQQMusicDesktop",
                "param": {
                    "grp": 1, "num_per_page": limit, "page_num": page, "query": keyword,
                    "remoteplace": "txt.newclient.top", "search_type": 0, "searchid": search_id(),
                },
            },
        });
        // Keep the original request budget. The last attempt uses the same
        // search service on the HTTPS endpoint already used by the catalogue.
        let response = if attempt == 3 {
            post_json(MUSICU, &data, &[("Referer", "https://y.qq.com/portal/player.html")]).await
        } else {
            signed_request(&data).await
        };
        let body = match response {
            Ok(b) => b,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        match parse_search(&body, limit) {
            Ok(result) => return Ok(result),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

fn search_code(response: &Value) -> Option<i64> {
    let value = response.get("code")?;
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn parse_search(body: &Value, limit: u32) -> Result<SearchResult> {
    let req = body.get("music.search.SearchCgiService")
        .filter(|v| !v.is_null())
        .unwrap_or(&body["req"]);
    let codes = (search_code(body), search_code(req));
    if codes != (Some(0), Some(0)) {
        bail!("tx search: code {:?} / {:?}", codes.0, codes.1);
    }
    let data = &req["data"];
    let songs = &data["body"]["song"]["list"];
    let total = data["meta"].u("sum");
    let list = to_music_list(songs);
    if !songs.is_array() || (list.is_empty() && (total > 0 || !songs.as_array().unwrap().is_empty())) {
        bail!("tx search: invalid song list");
    }
    Ok(SearchResult { list, all_page: total.div_ceil(limit as u64) as u32, total, limit, source: SOURCE.into() })
}

/// Search box suggestions.
pub async fn tip_search(keyword: &str) -> Result<Vec<String>> {
    let url = format!(
        "https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg?is_xml=0&format=json&key={}&loginUin=0&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq&needNewCode=0",
        urlencoding::encode(keyword)
    );
    let body = get_json(&url, &[("Referer", "https://y.qq.com/portal/player.html")]).await?;
    if !code_ok(&body) {
        bail!("tx tip search failed: code {}", body["code"]);
    }
    Ok(body["data"]["song"]["itemlist"]
        .as_array()
        .map(|a| a.iter().map(|i| format!("{} - {}", i.s("name"), i.s("singer"))).collect())
        .unwrap_or_default())
}

/// Hot search keywords.
pub async fn hot_search() -> Result<Vec<String>> {
    let body = json!({
        "comm": {
            "ct": "19", "cv": "1803", "guid": "0", "patch": "118", "psrf_access_token_expiresAt": 0,
            "psrf_qqaccess_token": "", "psrf_qqopenid": "", "psrf_qqunionid": "",
            "tmeAppID": "qqmusic", "tmeLoginType": 0, "uin": "0", "wid": "0",
        },
        "hotkey": {
            "method": "GetHotkeyForQQMusicPC",
            "module": "tencent_musicsoso_hotkey.HotkeyService",
            "param": { "search_id": "", "uin": 0 },
        },
    });
    let resp = post_json(MUSICU, &body, &[("Referer", "https://y.qq.com/portal/player.html")]).await?;
    if !code_ok(&resp) {
        bail!("tx hot search failed: code {}", resp["code"]);
    }
    Ok(resp["hotkey"]["data"]["vec_hotkey"]
        .as_array()
        .map(|a| a.iter().map(|i| i.s("query")).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default())
}

// ---------------------------------------------------------------- lyric & pic

static SONG_IDS: Lazy<Mutex<HashMap<String, i64>>> = Lazy::new(Default::default);

async fn song_id(info: &MusicInfo) -> Result<i64> {
    if let Some(id) = info.meta.tx_id.filter(|&id| id > 0) {
        return Ok(id);
    }
    let mid = &info.meta.song_id;
    if let Some(id) = SONG_IDS.lock().ok().and_then(|m| m.get(mid).copied()) {
        return Ok(id);
    }
    let id = song_detail(mid).await?["id"].as_i64().context("tx: song detail has no id")?;
    if let Ok(mut m) = SONG_IDS.lock() {
        m.insert(mid.clone(), id);
    }
    Ok(id)
}

/// Lyrics for a song from this platform.
pub async fn lyric(info: &MusicInfo) -> Result<LyricInfo> {
    let id = song_id(info).await.context("tx lyric: songId")?;
    let body = json!({
        "comm": { "ct": "19", "cv": "1859", "uin": "0" },
        "req": {
            "method": "GetPlayLyricInfo",
            "module": "music.musichallSong.PlayLyricInfo",
            "param": {
                "format": "json", "crypt": 1, "ct": 19, "cv": 1873, "interval": 0, "lrc_t": 0,
                "qrc": 1, "qrc_t": 0, "roma": 1, "roma_t": 0, "songID": id, "trans": 1, "trans_t": 0, "type": -1,
            },
        },
    });
    let hdrs = [
        ("referer", "https://y.qq.com"),
        ("user-agent", "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/86.0.4240.198 Safari/537.36"),
    ];
    let mut last_err = anyhow!("tx lyric failed");
    for _ in 0..3 {
        let resp = match post_json(MUSICU, &body, &hdrs).await {
            Ok(r) => r,
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        if !code_ok(&resp) || !code_ok(&resp["req"]) {
            last_err = anyhow!("tx lyric: code {} / {}", resp["code"], resp["req"]["code"]);
            continue;
        }
        let d = &resp["req"]["data"];
        let (lrc, tlrc, rlrc) = (decode_qrc(&d.s("lyric")), decode_qrc(&d.s("trans")), decode_qrc(&d.s("roma")));
        // Instrumentals come back with an empty `lyric`, as in LX.
        return Ok(lyric::parse(&lrc, &tlrc, &rlrc));
    }
    Err(last_err)
}

/// Cover URL when `info.meta.pic_url` is empty: album cover, else first singer's photo.
pub async fn pic(info: &MusicInfo) -> Result<Option<String>> {
    if let Some(url) = info.meta.pic_url.as_ref().filter(|u| !u.is_empty()) {
        return Ok(Some(url.clone()));
    }
    let mid = info.meta.album_mid.as_ref().or(info.meta.album_id.as_ref()).filter(|m| !m.is_empty() && *m != "空");
    if let Some(mid) = mid {
        return Ok(Some(album_pic(mid)));
    }
    let track = song_detail(&info.meta.song_id).await.context("tx pic")?;
    Ok(to_music_info(&track).and_then(|m| m.meta.pic_url))
}

// ---------------------------------------------------------------- leaderboards

const BOARDS: [(&str, &str); 25] = [
    ("4", "流行指数榜"), ("26", "热歌榜"), ("27", "新歌榜"), ("62", "飙升榜"), ("58", "说唱榜"),
    ("57", "喜力电音榜"), ("28", "网络歌曲榜"), ("5", "内地榜"), ("3", "欧美榜"), ("59", "香港地区榜"),
    ("16", "韩国榜"), ("60", "抖快榜"), ("29", "影视金曲榜"), ("17", "日本榜"), ("52", "腾讯音乐人原创榜"),
    ("36", "K歌金曲榜"), ("61", "台湾地区榜"), ("63", "DJ舞曲榜"), ("64", "综艺新歌榜"), ("65", "国风热歌榜"),
    ("67", "听歌识曲榜"), ("72", "动漫音乐榜"), ("73", "游戏音乐榜"), ("75", "有声榜"), ("131", "校园音乐人排行榜"),
];

/// bangid -> current period (e.g. "2026-12-01" or "2026_48").
static PERIODS: Lazy<Mutex<HashMap<String, String>>> = Lazy::new(Default::default);

fn https(url: &str) -> String {
    url.strip_prefix("http://").map(|r| format!("https://{r}")).unwrap_or_else(|| url.to_string())
}

/// One `GetAll` call gives every chart's cover and period.
async fn board_meta() -> Result<HashMap<String, String>> {
    let body = json!({
        "comm": { "ct": 20, "cv": 1859, "uin": 0 },
        "toplist": { "module": "musicToplist.ToplistInfoServer", "method": "GetAll", "param": {} },
    });
    let resp = post_json(MUSICU, &body, &[("User-Agent", UA_IE9)]).await?;
    if !code_ok(&resp) {
        bail!("tx toplist GetAll failed");
    }
    let mut pics = HashMap::new();
    let mut periods = PERIODS.lock().map_err(|_| anyhow!("periods lock"))?;
    for group in resp["toplist"]["data"]["group"].as_array().into_iter().flatten() {
        for t in group["toplist"].as_array().into_iter().flatten() {
            let id = t.s("topId");
            let period = t.s("period");
            if !period.is_empty() {
                periods.insert(id.clone(), period);
            }
            let pic = t.s("frontPicUrl");
            if !pic.is_empty() {
                pics.insert(id, https(&pic));
            }
        }
    }
    Ok(pics)
}

/// All charts of this platform.
pub async fn leaderboards() -> Result<Vec<BoardItem>> {
    // Covers are a bonus: never let them slow down or fail the chart list.
    let pics = lx_core::tokio::time::timeout(std::time::Duration::from_secs(5), board_meta())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    Ok(BOARDS
        .iter()
        .map(|&(id, name)| BoardItem {
            id: format!("tx__{id}"),
            name: name.into(),
            bangid: id.into(),
            pic: pics.get(id).cloned(),
        })
        .collect())
}

/// Scrapes chart periods from the PC top page (LX `getPeriods`).
async fn load_periods_from_html() -> Result<()> {
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"data-listname="(.+?)" data-tid=".*?/(.+?)" data-date="(.+?)" .+?</i>"#).expect("regex")
    });
    let html = get_text("https://c.y.qq.com/node/pc/wk_v15/top.html", &[]).await?;
    let mut periods = PERIODS.lock().map_err(|_| anyhow!("periods lock"))?;
    for c in RE.captures_iter(&html) {
        periods.insert(c[2].to_string(), c[3].to_string());
    }
    Ok(())
}

fn cached_period(bangid: &str) -> Option<String> {
    PERIODS.lock().ok()?.get(bangid).cloned()
}

/// Songs of one chart. `page` starts at 1. The whole chart (≤300) comes on page 1.
pub async fn leaderboard_list(bangid: &str, page: u32) -> Result<BoardListResult> {
    let bangid = bangid.trim_start_matches("tx__");
    let topid: i64 = bangid.parse().context("tx: bad bangid")?;
    let page = page.max(1);
    if page > 1 {
        return Ok(BoardListResult { list: vec![], total: 0, limit: BOARD_LIMIT, page, source: SOURCE.into() });
    }
    let period = match cached_period(bangid) {
        Some(p) => p,
        None => {
            if load_periods_from_html().await.is_err() {
                let _ = board_meta().await;
            }
            // An empty period makes the server use the latest one.
            cached_period(bangid).unwrap_or_default()
        }
    };
    let body = json!({
        "toplist": {
            "module": "musicToplist.ToplistInfoServer",
            "method": "GetDetail",
            "param": { "topid": topid, "num": BOARD_LIMIT, "period": period },
        },
        "comm": { "uin": 0, "format": "json", "ct": 20, "cv": 1859 },
    });
    let mut last_err = anyhow!("tx leaderboard failed");
    for _ in 0..3 {
        match post_json(MUSICU, &body, &[("User-Agent", UA_IE9)]).await {
            Ok(resp) if code_ok(&resp) && code_ok(&resp["toplist"]) => {
                let list = to_music_list(&resp["toplist"]["data"]["songInfoList"]);
                return Ok(BoardListResult {
                    total: list.len() as u64,
                    list,
                    limit: BOARD_LIMIT,
                    page: 1,
                    source: SOURCE.into(),
                });
            }
            Ok(resp) => last_err = anyhow!("tx leaderboard {bangid}: code {}", resp["code"]),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

// ---------------------------------------------------------------- playlists

/// Sort options of the playlist square. As in LX, with no tag selected
/// 最热/最新 load category 3 / 2; with a tag the sort is ignored.
pub fn songlist_sorts() -> Vec<SongListSort> {
    [("-1", "推荐"), ("3", "最热"), ("2", "最新")]
        .into_iter()
        .map(|(id, name)| SongListSort { id: id.into(), name: name.into() })
        .collect()
}

fn tag(id: String, name: String) -> Tag {
    Tag { id, name }
}

async fn hot_tags() -> Result<Vec<Tag>> {
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"class="c_bg_link js_tag_item" data-id="(\w+)">(.+?)</a>"#).expect("regex"));
    let html = get_text("https://c.y.qq.com/node/pc/wk_v15/category_playlist.html", &[]).await?;
    Ok(RE.captures_iter(&html).map(|c| tag(c[1].to_string(), decode_name(&c[2]))).collect())
}

/// Tag groups of the playlist square.
pub async fn songlist_tags() -> Result<TagsResult> {
    let data = json!({
        "tags": { "method": "get_all_categories", "param": { "qq": "" }, "module": "playlist.PlaylistAllCategoriesServer" },
    });
    let (resp, hot) = futures::join!(musicu_get(&data), hot_tags());
    let resp = resp.context("tx songlist tags")?;
    let tags = resp["tags"]["data"]["v_group"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| TagGroup {
            name: g.s("group_name"),
            list: g["v_item"].as_array().into_iter().flatten().map(|i| tag(i.s("id"), i.s("name"))).collect(),
        })
        .collect();
    Ok(TagsResult { hot_tag: hot.unwrap_or_default(), tags, source: SOURCE.into() })
}

fn desc_text(s: &str) -> Option<String> {
    let d = decode_name(s).replace("<br>", "\n");
    (!d.trim().is_empty()).then_some(d)
}

fn cover_url(cover: &Value) -> String {
    let u = cover.s("medium_url");
    if u.is_empty() { cover.s("default_url") } else { u }
}

fn date_ymd(secs: i64) -> Option<String> {
    use chrono::TimeZone;
    if secs <= 0 {
        return None;
    }
    let d = chrono::Local.timestamp_opt(secs, 0).single()?;
    Some(d.format("%Y-%m-%d").to_string())
}

async fn recommend_list(page: u32) -> Result<SongListPage> {
    let data = json!({
        "comm": { "cv": 1602, "ct": 20 },
        "playlist": {
            "module": "music.playlist.PlaylistSquare",
            "method": "GetRecommendWhole",
            "param": { "IsReqFeed": true, "FeedReq": { "From": (page - 1) * LIST_LIMIT, "Size": LIST_LIMIT } },
        },
    });
    let resp = musicu_get(&data).await.context("tx recommend playlists")?;
    let feed = &resp["playlist"]["data"]["FeedRsp"];
    let list = feed["List"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let b = &p["Playlist"]["basic"];
            SongListItem {
                id: b.s("tid"),
                name: decode_name(&b.s("title")),
                img: cover_url(&b["cover"]),
                author: decode_name(&b["creator"].s("nick")),
                play_count: format_play_count(b.u("play_cnt")),
                desc: desc_text(&b.s("desc")),
                total: Some(b.u("song_cnt")),
                time: date_ymd(b.u("modify_time") as i64),
                source: SOURCE.into(),
            }
        })
        .collect();
    Ok(SongListPage { list, total: feed.u("FromLimit"), page, limit: LIST_LIMIT, source: SOURCE.into() })
}

/// Playlist cards. Empty `tag_id` means all. `page` starts at 1.
pub async fn songlist_list(sort_id: &str, tag_id: &str, page: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let category = if tag_id.is_empty() {
        if sort_id == "-1" {
            return recommend_list(page).await;
        }
        sort_id
    } else {
        tag_id
    };
    let id: i64 = category.parse().with_context(|| format!("tx: bad playlist category {category}"))?;
    let data = json!({
        "comm": { "cv": 1602, "ct": 20 },
        "playlist": {
            "method": "get_category_content",
            "param": { "titleid": id, "caller": "0", "category_id": id, "size": LIST_LIMIT, "page": page - 1, "use_page": 1 },
            "module": "playlist.PlayListCategoryServer",
        },
    });
    let resp = musicu_get(&data).await.with_context(|| format!("tx playlists of category {id}"))?;
    let content = &resp["playlist"]["data"]["content"];
    let list = content["v_item"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            let b = &i["basic"];
            SongListItem {
                id: b.s("tid"),
                name: decode_name(&b.s("title")),
                img: cover_url(&b["cover"]),
                author: decode_name(&b["creator"].s("nick")),
                play_count: format_play_count(b.u("play_cnt")),
                desc: desc_text(&b.s("desc")),
                total: None,
                time: None,
                source: SOURCE.into(),
            }
        })
        .collect();
    Ok(SongListPage { list, total: content.u("total_cnt"), page, limit: LIST_LIMIT, source: SOURCE.into() })
}

/// Playlist search (`client_music_search_songlist`). `page` starts at 1.
pub async fn songlist_search(keyword: &str, page: u32, limit: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let limit = if limit == 0 { 20 } else { limit.min(50) };
    let url = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_music_search_songlist?page_no={}&num_per_page={limit}&format=json&query={}&remoteplace=txt.yqq.playlist&inCharset=utf8&outCharset=utf-8",
        page - 1,
        urlencoding::encode(keyword),
    );
    let hdrs = [
        ("User-Agent", "Mozilla/5.0 (compatible; MSIE 9.0; Windows NT 6.1; WOW64; Trident/5.0)"),
        ("Referer", "https://y.qq.com/portal/search.html"),
    ];
    // LX 的 tx search 遇到非 0 code 会重试（`retryNum > 5` 放弃）；这里同样最多 3 次。
    let mut last_err: Option<lx_core::Error> = None;
    let mut body = Value::Null;
    for _ in 0..3 {
        match get_json(&url, &hdrs).await {
            Ok(v) if v["code"].as_i64().unwrap_or(-1) == 0 => {
                body = v;
                last_err = None;
                break;
            }
            Ok(v) => last_err = Some(anyhow!("tx songlist search: code {}", v["code"])),
            Err(e) => last_err = Some(e),
        }
    }
    if let Some(e) = last_err {
        return Err(e).context("tx songlist search");
    }
    let data = &body["data"];
    let list: Vec<SongListItem> = data["list"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|i| i.s("dissid") != "")
                .map(|i| SongListItem {
                    id: i.s("dissid"),
                    name: decode_name(&i.s("dissname")),
                    img: i.s("imgurl"),
                    author: decode_name(&i["creator"].s("name")),
                    play_count: format_play_count(i.u("listennum")),
                    desc: desc_text(&decode_name(&i.s("introduction"))),
                    total: Some(i.u("song_count")).filter(|&t| t > 0),
                    time: None,
                    source: SOURCE.into(),
                })
                .collect()
        })
        .unwrap_or_default();
    let total = data.u("sum");
    Ok(SongListPage { list, total, page, limit, source: SOURCE.into() })
}

/// Accepts a bare id or a share link (`/playlist/123`, `...?id=123`, short links).
async fn playlist_id(id: &str) -> Result<String> {
    static LINK: Lazy<Regex> = Lazy::new(|| Regex::new(r"/playlist/(\d+)").expect("regex"));
    static LINK2: Lazy<Regex> = Lazy::new(|| Regex::new(r"[?&]id=(\d+)").expect("regex"));
    let id = id.trim();
    if !id.contains(['?', '&', ':', '/']) {
        return Ok(id.to_string());
    }
    let mut link = id.to_string();
    if !LINK.is_match(&link) && !LINK2.is_match(&link) {
        // Short link: follow redirects and read the final URL.
        let resp = lx_core::public_net::share_link(id)?.send().await.map_err(|e| e.without_url()).context("TX playlist link")?;
        link = resp.url().to_string();
    }
    LINK.captures(&link)
        .or_else(|| LINK2.captures(&link))
        .map(|c| c[1].to_string())
        .with_context(|| format!("tx: no playlist id in {link}"))
}

/// Fallback detail API (LX `getListDetail2`).
async fn songlist_detail2(id: &str) -> Result<SongListDetail> {
    let disstid: i64 = id.parse().context("tx: bad playlist id")?;
    let body = json!({
        "comm": {
            "cv": 4747474, "ct": 24, "format": "json", "inCharset": "utf-8", "outCharset": "utf-8",
            "platform": "yqq.json", "needNewCode": 1, "uin": 0,
        },
        "req_1": {
            "module": "music.srfDissInfo.aiDissInfo",
            "method": "uniform_get_Dissinfo",
            "param": {
                "disstid": disstid, "userinfo": 1, "tag": 1, "orderlist": 1, "song_begin": 0,
                "song_num": 100000, "onlysonglist": 0, "enc_host_uin": "",
            },
        },
    });
    let referer = format!("https://y.qq.com/n/yqq/playsquare/{id}.html");
    let resp = post_json(MUSICU, &body, &[("Origin", "https://y.qq.com"), ("Referer", &referer)]).await?;
    if !code_ok(&resp) || !code_ok(&resp["req_1"]) {
        bail!("tx playlist: code {} / {}", resp["code"], resp["req_1"]["code"]);
    }
    let d = &resp["req_1"]["data"];
    let dir = &d["dirinfo"];
    let list = to_music_list(&d["songlist"]);
    Ok(SongListDetail {
        page: 1,
        limit: list.len() as u32 + 1,
        total: d.u("total_song_num").max(list.len() as u64),
        list,
        source: SOURCE.into(),
        info: SongListInfo {
            name: dir.s("title"),
            img: dir.s("picurl"),
            desc: desc_text(&dir.s("desc")),
            author: dir.s("host_nick"),
            play_count: format_play_count(dir.u("listennum")),
        },
    })
}

/// Playlist detail with its songs. `id` is the playlist id as returned in `SongListItem.id`
/// (share links are accepted too). All songs come on page 1.
pub async fn songlist_detail(id: &str, page: u32) -> Result<SongListDetail> {
    let id = playlist_id(id).await?;
    let mut detail = songlist_detail1(&id).await;
    if detail.is_err() {
        detail = songlist_detail2(&id).await;
    }
    let mut detail = detail?;
    if page > 1 {
        detail.list.clear();
        detail.page = page;
    }
    Ok(detail)
}

async fn songlist_detail1(id: &str) -> Result<SongListDetail> {
    let url = format!(
        "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?type=1&json=1&utf8=1&onlysong=0&new_format=1&disstid={id}&loginUin=0&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json&needNewCode=0"
    );
    let referer = format!("https://y.qq.com/n/yqq/playsquare/{id}.html");
    let body = get_json(&url, &[("Origin", "https://y.qq.com"), ("Referer", &referer)]).await?;
    let cd = &body["cdlist"][0];
    if !code_ok(&body) || body.u("subcode") != 0 || !cd.is_object() {
        bail!("tx playlist: code {} / {}", body["code"], body["subcode"]);
    }
    let list = to_music_list(&cd["songlist"]);
    Ok(SongListDetail {
        page: 1,
        limit: list.len() as u32 + 1,
        total: list.len() as u64,
        list,
        source: SOURCE.into(),
        info: SongListInfo {
            name: cd.s("dissname"),
            img: cd.s("logo"),
            desc: desc_text(&cd.s("desc")),
            author: cd.s("nickname"),
            play_count: format_play_count(cd.u("visitnum")),
        },
    })
}

// ---------------------------------------------------------------- covers

/// Rewrites a cover URL from this platform's CDN to about `px`×`px` when the CDN
/// supports sizing (the UI asks for ~600 px artwork); otherwise returns it unchanged.
///
/// - `y.gtimg.cn/.../T002R300x300M000…` (album) and `T001` (singer): 150/300/500/800 exist.
/// - `qpic.y.qq.com/music_cover/…/300?n=1` (playlists): 150/300/600.
/// - `music-file.y.qq.com/…?imageView2/4/w/300/h/300` (playlists): any size.
/// - `T003` chart covers only exist at 300, so they are left alone.
pub fn resize_pic(url: &str, px: u32) -> String {
    static GTIMG: Lazy<Regex> = Lazy::new(|| Regex::new(r"(T00[12]R)\d+x\d+(M)").expect("regex"));
    static QPIC: Lazy<Regex> = Lazy::new(|| Regex::new(r"(/music_cover/[^/?]+/)\d+(\?|$)").expect("regex"));
    static IMAGE_VIEW: Lazy<Regex> = Lazy::new(|| Regex::new(r"(imageView2/\d+/w/)\d+(/h/)\d+").expect("regex"));
    let snap = |sizes: &[u32]| sizes.iter().copied().find(|&s| s >= px).unwrap_or(sizes[sizes.len() - 1]);
    if GTIMG.is_match(url) {
        let s = snap(&[150, 300, 500, 800]);
        return GTIMG.replace(url, format!("${{1}}{s}x{s}${{2}}")).into_owned();
    }
    if QPIC.is_match(url) {
        let s = snap(&[150, 300, 600]);
        return QPIC.replace(url, format!("${{1}}{s}${{2}}")).into_owned();
    }
    if IMAGE_VIEW.is_match(url) {
        return IMAGE_VIEW.replace(url, format!("${{1}}{px}${{2}}{px}")).into_owned();
    }
    url.to_string()
}

/// 评论（热评 + 最新）。移植自 LX `tx/comment.js` 的 `getHotComment` / `getComment`。
///
/// 两个接口形状完全不同，都要 `songId`（**不是** songmid，得先 `song_id()` 转）：
/// - 热评：`musicu.fcg` 的 `music.globalComment.CommentRead / GetHotCommentList`（JSON body）；
/// - 最新：`fcg_global_comment_h5.fcg` 的老接口（form 表单，`cmd=8`）。
///
/// TX的评论量比WY大得多（用户反馈：不少歌WY根本没收录），
/// 所以 `lx-service` 的 `comment` 命令现在能对 tx 源生效了。
pub async fn comments(info: &MusicInfo, limit: u32) -> Result<CommentResult> {
    comments_page(info, limit, 0).await
}

/// 带翻页偏移的版本。`offset` = 已加载条数，换算成 `page`（page 从 1 开始）。
pub async fn comments_page(info: &MusicInfo, limit: u32, offset: u32) -> Result<CommentResult> {
    let limit = limit.clamp(1, 50);
    let page = offset / limit + 1;
    let sid = song_id(info).await.context("tx comments: songId")?;

    // —— 热评（musicu.fcg）——
    let hot_body = json!({
        "comm": {
            "cv": 4747474, "ct": 24, "format": "json",
            "inCharset": "utf-8", "outCharset": "utf-8",
            "notice": 0, "platform": "yqq.json", "needNewCode": 1, "uin": 0
        },
        "req": {
            "module": "music.globalComment.CommentRead",
            "method": "GetHotCommentList",
            "param": {
                "BizType": 1,
                "BizId": sid.to_string(),
                "LastCommentSeqNo": "",
                "PageSize": limit,
                "PageNum": page - 1,
                "HotType": 1,
                "WithAirborne": 0,
                "PicEnable": 1
            }
        }
    });
    let hot = post_json(
        MUSICU,
        &hot_body,
        &[
            ("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/113.0.0.0 Safari/537.36 Edg/113.0.0.0"),
            ("Referer", "https://y.qq.com/"),
            ("Origin", "https://y.qq.com"),
        ],
    )
    .await
    .ok()
    .filter(|v| code_ok(v))
    .map(|v| {
        let c = &v["req"]["data"]["CommentList"];
        let total = c["Total"].as_u64().unwrap_or(0);
        (parse_tx_comments(&c["Comments"], true), total)
    })
    .unwrap_or((Vec::new(), 0));

    // —— 最新（fcg_global_comment_h5.fcg，form 表单）——
    let new_url = "https://c.y.qq.com/base/fcgi-bin/fcg_global_comment_h5.fcg";
    let pagenum = (page - 1).to_string();
    let pagesize = limit.to_string();
    let topid = sid.to_string();
    let new = post_form(
        new_url,
        &[
            ("uin", "0"),
            ("format", "json"),
            ("cid", "205360772"),
            ("reqtype", "2"),
            ("biztype", "1"),
            ("topid", &topid),
            ("cmd", "8"),
            ("needmusiccrit", "1"),
            ("pagenum", &pagenum),
            ("pagesize", &pagesize),
        ],
        &[("User-Agent", UA_IE9)],
    )
    .await
    .ok()
    .filter(|v| code_ok(v))
    .map(|v| {
        let c = &v["comment"];
        let total = c["commenttotal"].as_u64().unwrap_or(0);
        (parse_tx_comments(&c["commentlist"], false), total)
    })
    .unwrap_or((Vec::new(), 0));

    if hot.0.is_empty() && new.0.is_empty() {
        bail!("tx comments: 没有拿到评论（接口可能变动）");
    }
    Ok(CommentResult {
        hot: hot.0,
        new: new.0,
        hot_total: hot.1,
        new_total: new.1,
    })
}

/// 把TX的两种评论形状统一成 `Comment`。
///
/// 热评（`Comments[]`）字段是 PascalCase：`Content`/`Nick`/`Avatar`/`PraiseNum`/
/// `PubTime`/`SubComments`；最新（`commentlist[]`）是 snake_case：
/// `rootcommentcontent`/`rootcommentnick`/`avatarurl`/`praisenum`/`time`/
/// `middlecommentcontent`。时间都是**秒**（上游 `formatTime` 会在短于 10 位时置 null）。
fn parse_tx_comments(list: &Value, hot: bool) -> Vec<Comment> {
    let Some(arr) = list.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|c| {
            // 两种形状的字段名不同，取到哪个用哪个。
            let text = if hot { c.s("Content") } else { c.s("rootcommentcontent") };
            let text = replace_tx_emoji(&text).replace("\n", "
");
            if text.is_empty() {
                return None;
            }
            let (id, user, avatar, liked, raw_time, replies) = if hot {
                (
                    format!("{}_{}", c.s("SeqNo"), c.s("CmId")),
                    c.s("Nick"),
                    c.s("Avatar"),
                    c.u("PraiseNum"),
                    c.u("PubTime"),
                    c["SubComments"].as_array().map(|a| a.len() as u64).unwrap_or(0),
                )
            } else {
                (
                    format!("{}_{}", c.s("rootcommentid"), c.s("commentid")),
                    c.s("rootcommentnick").trim_start_matches('@').to_string(),
                    c.s("avatarurl"),
                    c.u("praisenum"),
                    c.u("time"),
                    c["middlecommentcontent"].as_array().map(|a| a.len() as u64).unwrap_or(0),
                )
            };
            // 上游 `formatTime`: 不足 10 位的时间戳当作无效（WY是 13 位毫秒，这里是秒）
            let time = if raw_time >= 1_000_000_000 {
                if raw_time > 1_000_000_000_000 { raw_time / 1000 } else { raw_time }
            } else {
                0
            };
            Some(Comment {
                id,
                text,
                user_name: user,
                avatar,
                liked_count: liked,
                time,
                reply_count: replies,
            })
        })
        .collect()
}

/// TX评论里的表情是 `[em]e400846[/em]` 这种码，替换成对应 emoji（只做常见的十几个，
/// 认不出来的**删掉标记保留空** —— 官方 `emojis` 表有 30 多个，全抄太重）。
fn replace_tx_emoji(msg: &str) -> String {
    if !msg.contains("[em]") {
        return msg.to_string();
    }
    const EMOJIS: &[(&str, &str)] = &[
        ("e400822", "😀"), ("e400824", "😂"), ("e400823", "😄"), ("e400825", "😃"),
        ("e400828", "😆"), ("e400829", "😇"), ("e400830", "😈"), ("e400831", "😉"),
        ("e400832", "😊"), ("e400833", "😋"), ("e400834", "😌"), ("e400835", "😍"),
        ("e400836", "😎"), ("e400837", "😏"), ("e400841", "😓"), ("e400843", "😕"),
        ("e400844", "😖"), ("e400846", "😘"), ("e400847", "😙"), ("e400855", "😡"),
        ("e400862", "😨"), ("e400867", "😭"), ("e400873", "😳"), ("e400874", "😴"),
        ("e400875", "😫"), ("e400877", "😷"), ("e400116", "🌹"), ("e400126", "🍃"),
        ("e400132", "🍉"), ("e400181", "🍺"), ("e400186", "🥧"), ("e400343", "🐷"),
        ("e400613", "💋"), ("e401067", "☕️"), ("e401236", "❤️"),
    ];
    let mut out = msg.to_string();
    // 逐个 `[em]xxx[/em]` 替换；找不到的直接删标记（不留 "e400846" 这种裸串给用户看）。
    while let Some(i) = out.find("[em]") {
        let Some(rel_end) = out[i..].find("[/em]") else { break };
        let end = i + rel_end + "[/em]".len();
        let code = &out[i + "[em]".len()..i + rel_end];
        let rep = EMOJIS.iter().find(|(k, _)| *k == code).map(|(_, v)| *v).unwrap_or("");
        out.replace_range(i..end, rep);
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_rejects_missing_data_but_accepts_no_results() {
        let mut body = json!({"code":0,"music.search.SearchCgiService":{"code":0,"data":{"meta":{"sum":0}}}});
        assert!(parse_search(&body, 10).is_err());
        body["music.search.SearchCgiService"]["data"]["body"] = json!({"song":{"list":[]}});
        assert!(parse_search(&body, 10).unwrap().list.is_empty());
        body["music.search.SearchCgiService"]["data"]["meta"]["sum"] = json!(1);
        assert!(parse_search(&body, 10).is_err());
        body["music.search.SearchCgiService"]["data"]["body"]["song"]["list"] = json!([{"mid":"abc","title":"fixture"}]);
        assert_eq!(parse_search(&body, 10).unwrap().list.len(), 1);
    }

    #[test]
    fn accepts_aliased_search_envelope_and_string_codes() {
        let mut body = json!({"code":"0","req":{"code":"0","data":{"meta":{"sum":1},
            "body":{"song":{"list":[{"mid":"fixture","title":"test"}]}}}}});
        assert_eq!(parse_search(&body, 10).unwrap().list.len(), 1);
        body["music.search.SearchCgiService"] = Value::Null;
        assert_eq!(parse_search(&body, 10).unwrap().total, 1);
        body["req"]["code"] = json!("1");
        assert!(parse_search(&body, 10).is_err());
        body["req"]["code"] = Value::Null;
        assert!(parse_search(&body, 10).is_err());
        body["req"]["code"] = json!(0);
        body["code"] = json!(1);
        assert!(parse_search(&body, 10).is_err());
    }

    #[test]
    fn sign_shape() {
        let s = zzc_sign("{\"a\":1}");
        assert!(s.starts_with("zzc") && s.len() > 30 && s == s.to_lowercase());
    }

    // TX评论：热评（PascalCase）/最新（snake_case）两种形状都要能解析出 Comment。
    #[test]
    fn parse_tx_comments_both_shapes() {
        // 热评形状
        let hot = json!([{
            "SeqNo": "1", "CmId": "cm1", "Content": "好听\n[em]e400824[/em]",
            "Nick": "小明", "Avatar": "https://a/1.jpg", "PraiseNum": 42,
            "PubTime": 1700000000, "SubComments": [{"a":1},{"b":2}]
        }]);
        let c = parse_tx_comments(&hot, true);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, "1_cm1");
        assert_eq!(c[0].user_name, "小明");
        assert_eq!(c[0].liked_count, 42);
        assert_eq!(c[0].time, 1700000000);
        assert_eq!(c[0].reply_count, 2);
        assert!(c[0].text.contains('\u{1F602}'), "表情码要换成 emoji: {:?}", c[0].text);
        assert!(c[0].text.contains('\n'), "换行要保留: {:?}", c[0].text);

        // 最新形状（nick 带 @ 前缀要去掉）
        let new = json!([{
            "rootcommentid": "r1", "commentid": "c1",
            "rootcommentcontent": "不错", "rootcommentnick": "@张三",
            "avatarurl": "https://a/2.jpg", "praisenum": 7,
            "time": 1700000123, "middlecommentcontent": [{"x":1}]
        }]);
        let c = parse_tx_comments(&new, false);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, "r1_c1");
        assert_eq!(c[0].user_name, "张三", "昵称前面的 @ 要去掉");
        assert_eq!(c[0].liked_count, 7);
        assert_eq!(c[0].reply_count, 1);
    }

    // 空内容/无效时间戳：要过滤掉或者置 0，不能崩。
    #[test]
    fn parse_tx_comments_skips_empty_and_bad_time() {
        // Content 为空 → 整条丢掉
        let empty = json!([{"SeqNo": "1", "CmId": "a", "Content": "", "PubTime": 1700000000}]);
        assert!(parse_tx_comments(&empty, true).is_empty());
        // 时间戳不足 10 位（上游 formatTime 也这么判）→ 当作未知 0
        let short = json!([{"SeqNo": "1", "CmId": "b", "Content": "x", "PubTime": 123}]);
        assert_eq!(parse_tx_comments(&short, true)[0].time, 0);
        // 非数组 / null 不 panic
        assert!(parse_tx_comments(&json!(null), true).is_empty());
        assert!(parse_tx_comments(&json!({"a":1}), false).is_empty());
    }

    // 表情码：认识的换 emoji，不认识的删掉标记（不能把 e400999 这种裸串漏给用户）。
    #[test]
    fn replace_tx_emoji_drops_unknown_codes() {
        assert_eq!(replace_tx_emoji("没有表情"), "没有表情");
        assert_eq!(replace_tx_emoji("[em]e400824[/em]"), "\u{1F602}");
        // 未知码 → 空（标记删掉、不留裸码）
        assert_eq!(replace_tx_emoji("a[em]e999999[/em]b"), "ab");
        // 一行里多个
        assert_eq!(replace_tx_emoji("[em]e400824[/em]和[em]e401236[/em]"), "\u{1F602}和\u{2764}\u{FE0F}");
        // 残缺标记不能 panic / 不能死循环
        assert_eq!(replace_tx_emoji("[em]e400824"), "[em]e400824");
    }

    #[test]
    fn resize() {
        let a = "https://y.gtimg.cn/music/photo_new/T002R300x300M000002NxiF00T5YRT_1.jpg";
        assert_eq!(resize_pic(a, 600), "https://y.gtimg.cn/music/photo_new/T002R800x800M000002NxiF00T5YRT_1.jpg");
        assert_eq!(resize_pic(a, 400), a.replace("300x300", "500x500"));
        let q = "http://qpic.y.qq.com/music_cover/abc/300?n=1";
        assert_eq!(resize_pic(q, 600), "http://qpic.y.qq.com/music_cover/abc/600?n=1");
        let m = "https://music-file.y.qq.com/songlist/u/x/y.jpg?imageView2/4/w/300/h/300";
        assert_eq!(resize_pic(m, 640), "https://music-file.y.qq.com/songlist/u/x/y.jpg?imageView2/4/w/640/h/640");
        let t3 = "https://y.gtimg.cn/music/photo_new/T003R300x300M000001EA08Y20uQlm.jpg";
        assert_eq!(resize_pic(t3, 600), t3);
        assert_eq!(resize_pic("https://example.com/a.jpg", 600), "https://example.com/a.jpg");
    }
}
