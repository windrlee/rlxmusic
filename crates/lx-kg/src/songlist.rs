// Modified by RLxMusic from LX Music AM. See NOTICE and docs/audit.md.
//! Playlist square (`kg/songList.js`): sorts, tags, cards and playlist detail.

use crate::{cover, ordered_entries, retry, song, Quality, RawSong};
use futures::future::try_join_all;
use lx_core::http::{get_text, parse_json_loose, post_json, ValueExt};
use lx_core::regex::Regex;
use lx_core::util::{decode_name, format_play_count, now_ms};
use lx_core::*;
use std::collections::HashSet;
use std::sync::LazyLock;

pub(super) const CATALOGUE_KEY: &str = "OIlwieks28dk2k092lksi2UIkp";
const SPECIAL: &str = "https://www2.kugou.kugou.com/yueku/v9/special";

static LIST_DATA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"global\.(?:data|features)\s*=\s*").expect("regex"));

pub(super) fn page_items(html: &str) -> Result<Value> {
    for mat in LIST_DATA_RE.find_iter(html) {
        // Consume only a JSON array, never evaluate page JavaScript.
        let mut stream = serde_json::Deserializer::from_str(&html[mat.end()..]).into_iter::<Vec<Value>>();
        if let Some(Ok(items)) = stream.next() {
            let songs: Vec<_> = items.iter().filter_map(|row| {
                ["hash","Hash","FileHash","fileHash"].iter().map(|k| row.s(k))
                    .find(|s| !s.is_empty()).map(|hash| json!({"hash":hash}))
            }).collect();
            if !songs.is_empty() { return Ok(Value::Array(songs)); }
        }
    }
    bail!("KG page missing track metadata")
}

pub(super) async fn web_chart(id: &str, page: u32) -> Result<BoardListResult> {
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) { bail!("invalid chart id"); }
    let html = get_text(&format!("https://www.kugou.com/yy/rank/home/{page}-{id}.html"), &[]).await?;
    let rows = page_items(&html)?;
    let list = music_infos(&rows).await?;
    if list.is_empty() { bail!("empty KG web chart"); }
    let limit = rows.as_array().unwrap().len() as u32;
    let next = html.contains(&format!("/rank/home/{}-{id}.html", page.saturating_add(1)));
    let total = u64::from(page) * u64::from(limit) + u64::from(next);
    Ok(BoardListResult { list, total, page, limit, source: crate::SOURCE.into() })
}

#[test]
fn page_items_reads_only_json() {
    let html = r#"global.features = [
        {"FileHash":"abc","nested":[1,2]},{"hash":"xyz"}]; ignored();"#;
    let rows = page_items(html).unwrap();
    assert_eq!(rows, json!([{"hash":"abc"},{"hash":"xyz"}]));
    assert!(page_items("global.data = load();").is_err());
    assert!(page_items("global.data = [];").is_err());
}
static LIST_INFO_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"global = \{[\s\S]+?name: "(.+)"[\s\S]+?pic: "(.+)"[\s\S]+?\};"#).expect("regex"));
static DETAIL_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^.+/(\d+)\.html(?:\?.*|&.*$|#.*$|$)").expect("regex"));

pub fn sorts() -> Vec<SongListSort> {
    [("5", "推荐"), ("6", "最热"), ("7", "最新"), ("3", "热藏"), ("8", "飙升")]
        .into_iter()
        .map(|(id, name)| SongListSort { id: id.into(), name: name.into() })
        .collect()
}

fn info_url(tag_id: &str) -> String {
    if tag_id.is_empty() {
        format!("{SPECIAL}/getSpecial?is_smarty=1&")
    } else {
        format!("{SPECIAL}/getSpecial?is_smarty=1&cdn=cdn&t=5&c={tag_id}")
    }
}

/// GET `getSpecial`, insisting on `status == 1`. Returns the raw text too (for key order).
async fn get_special(url: &str) -> Result<(String, Value)> {
    retry(3, || async {
        let text = get_text(url, &[]).await?;
        let body = parse_json_loose(&text)?;
        if body.u("status") != 1 {
            bail!("kg getSpecial status {}", body.s("status"));
        }
        Ok((text, body))
    })
    .await
}

pub async fn tags() -> Result<TagsResult> {
    let (text, body) = get_special(&info_url("")).await.context("kg songlist tags")?;
    let data = &body["data"];
    let hot_tag = if data["hotTag"].u("status") == 1 {
        ordered_entries(&text, &["data", "hotTag", "data"], &data["hotTag"]["data"])
            .into_iter()
            .map(|(_, t)| Tag { id: t.s("special_id"), name: decode_name(&t.s("special_name")) })
            .collect()
    } else {
        vec![]
    };
    let tags = ordered_entries(&text, &["data", "tagids"], &data["tagids"])
        .into_iter()
        .map(|(name, group)| TagGroup {
            name,
            list: group["data"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| Tag { id: t.s("id"), name: decode_name(&t.s("name")) })
                .collect(),
        })
        .collect();
    Ok(TagsResult { hot_tag, tags, source: crate::SOURCE.into() })
}

fn filter_list(raw: &Value) -> Vec<SongListItem> {
    raw.as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            crate::collection::remember(item);
            let total_play = item.s("total_play_count");
            let time = [item.s("publish_time"), item.s("publishtime")].into_iter().find(|t| !t.is_empty());
            let img = [item.s("img"), item.s("imgurl")].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            let total = item.u("songcount");
            SongListItem {
                id: format!("id_{}", item.s("specialid")),
                name: decode_name(&item.s("specialname")),
                img: cover(&img).unwrap_or_default(),
                author: decode_name(&item.s("nickname")),
                play_count: if total_play.is_empty() { format_play_count(item.u("play_count")) } else { total_play },
                desc: Some(decode_name(&item.s("intro"))).filter(|d| !d.is_empty()),
                total: (total > 0).then_some(total),
                time: time.map(|t| t.chars().take(10).collect()),
                source: crate::SOURCE.into(),
            }
        })
        .collect()
}

/// `everydayrec` recommendations LX prepends to page 1 of 推荐 / all tags.
async fn recommend() -> Result<Vec<SongListItem>> {
    let body = json!({
        "appid": 1001, "clienttime": 1566798337219u64, "clientver": 8275,
        "key": "f1f93580115bb106680d2375f8032d96", "mid": "0",
        "platform": "pc", "userid": "0", "return_min": 6, "return_max": 15,
    });
    let hdrs = [("User-Agent", "KuGou2012-8275-web_browser_event_handler")];
    let res = post_json("https://everydayrec.service.kugou.com/guess_special_recommend", &body, &hdrs).await?;
    if res.u("status") != 1 {
        bail!("kg recommend status {}", res.s("status"));
    }
    Ok(filter_list(&res["data"]["special_list"]))
}

pub async fn list(sort_id: &str, tag_id: &str, page: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let list_url = format!("{SPECIAL}/getSpecial?is_ajax=1&cdn=cdn&t={sort_id}&c={tag_id}&p={page}");
    let info_url = info_url(tag_id);
    let with_rec = tag_id.is_empty() && page == 1 && sort_id == "5";
    let (cards, info, rec) = tokio::join!(get_special(&list_url), get_special(&info_url), async {
        if with_rec {
            recommend().await.unwrap_or_default()
        } else {
            vec![]
        }
    });
    let mut list = rec;
    match cards {
        Ok((_, body)) => list.extend(filter_list(&body["special_db"])),
        Err(e) if list.is_empty() && with_rec => {
            let mobile = lx_core::http::get_json("https://m.kugou.com/plist/index?json=true", &[])
                .await.with_context(|| format!("KG playlist directory unavailable ({e:#})"))?;
            list = filter_list(&mobile["plist"]["list"]["info"]);
            if list.is_empty() { bail!("KG mobile playlist directory empty"); }
        }
        Err(e) if list.is_empty() => return Err(e.context("kg songlist list")),
        Err(_) => {} // First-page recommendations are independently useful.
    }
    let fallback = Value::Null;
    let params = info.as_ref().map(|v| &v.1["data"]["params"]).unwrap_or(&fallback);
    Ok(SongListPage {
        total: params.u("total").max(list.len() as u64),
        page,
        limit: if params.u("pagesize") == 0 { list.len().max(1) as u32 } else { params.u("pagesize") as u32 },
        list,
        source: crate::SOURCE.into(),
    })
}

/// Resolves `id_123`, a bare special id or a `.../special/single/123.html` link.
/// Playlist search (`/api/v3/search/special`). `page` starts at 1.
pub async fn search(keyword: &str, page: u32, limit: u32) -> Result<SongListPage> {
    let page = page.max(1);
    let limit = if limit == 0 { 20 } else { limit.min(50) };
    let url = format!(
        "https://msearchretry.kugou.com/api/v3/search/special?keyword={}&page={page}&pagesize={limit}&showtype=10&filter=0&version=7910&sver=2",
        lx_core::urlencoding::encode(keyword),
    );
    let body = retry(3, || async {
        let v = lx_core::http::get_json(&url, &[]).await?;
        if v["errcode"].as_i64().unwrap_or(0) != 0 {
            bail!("kg songlist search: errcode {}", v.u("errcode"));
        }
        Ok(v)
    })
    .await
    .context("kg songlist search")?;
    let list: Vec<SongListItem> = body["data"]["info"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|i| i.s("specialid") != "")
                .map(|i| SongListItem {
                    id: format!("id_{}", i.s("specialid")),
                    name: i.s("specialname"),
                    // 搜索接口给的 imgurl 带 `{size}` 占位符，不填就是 404（app 的 cover()
                    // 不传 source 不会走 resize_pic）。这里直接复用 cover() 填成 480。
                    img: cover(&i.s("imgurl")).unwrap_or_default(),
                    author: i.s("nickname"),
                    play_count: format_play_count(i.u("playcount")),
                    desc: Some(i.s("intro")).filter(|s| !s.is_empty()),
                    total: Some(i.u("songcount")).filter(|&t| t > 0),
                    time: None,
                    source: crate::SOURCE.into(),
                })
                .collect()
        })
        .unwrap_or_default();
    let total = body["data"].u("total");
    Ok(SongListPage { list, total, page, limit, source: crate::SOURCE.into() })
}

fn special_id(id: &str) -> Result<String> {
    let id = id.trim();
    if id.contains("special/single/") {
        if let Some(c) = DETAIL_LINK_RE.captures(id) {
            return Ok(c[1].to_string());
        }
    }
    let id = id.strip_prefix("id_").unwrap_or(id);
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(id.to_string());
    }
    bail!("kg songlist: unsupported playlist id")
}

pub async fn detail(id: &str, page: u32) -> Result<SongListDetail> {
    if let Some(web_id) = crate::playlist_web::web_id(id) {
        let mut lookup_error = None;
        if web_id.starts_with("gcid_") {
            match crate::collection::web_collection(web_id, page).await {
                Ok(detail) => return Ok(detail),
                Err(e) => lookup_error = Some(e.context("KG web identifier lookup")),
            }
        }
        if page > 1 {
            if let Some(e) = lookup_error { return Err(e); }
            return crate::collection::next(web_id, page).await;
        }
        let html = crate::playlist_web::page_html(web_id).await?;
        if let Some(detail) = crate::collection::desktop(web_id, &html) { return Ok(detail); }
        let raw = match crate::playlist_web::tracks(&html) {
            Ok(rows) => rows,
            Err(_) if crate::collection::remember_web(web_id, &html) => return crate::collection::next(web_id, 1).await,
            Err(e) => return Err(lookup_error.unwrap_or(e)),
        };
        let list = music_infos(&raw).await?;
        if list.is_empty() { bail!("KG empty web playlist"); }
        return Ok(SongListDetail {
            page: 1, limit: list.len() as u32, total: list.len() as u64, list,
            source: crate::SOURCE.into(), info: SongListInfo::default(),
        });
    }
    let sid = special_id(id)?;
    if page > 1 {
        if let Ok(detail) = crate::collection::next(&sid, page).await { return Ok(detail); }
        return crate::playlist_mobile::detail(&sid, page).await;
    }
    let url = format!("https://www.kugou.com/yy/special/single/{sid}.html");
    let response = get_text(&url, &[]).await;
    if let Ok(html) = &response {
        if let Some(detail) = crate::collection::desktop(&sid, html) { return Ok(detail); }
    }
    let web = response.and_then(|html| crate::playlist_web::tracks(&html).map(|rows| (html, rows)));
    let (html, raw) = match web {
        Ok(data) => data,
        Err(_) => match crate::playlist_mobile::detail(&sid, page).await {
            Ok(data) => return Ok(data),
            Err(mobile_error) => {
                // Preserve the legacy route without reporting its DNS failure as the primary error.
                let old = format!("{SPECIAL}/single/{sid}-5-9999.html");
                match get_text(&old, &[]).await.and_then(|html| page_items(&html).map(|rows| (html, rows))) {
                    Ok(data) => data,
                    Err(_) => return Err(mobile_error),
                }
            }
        },
    };
    let list = music_infos(&raw).await?;
    let (name, img) = LIST_INFO_RE
        .captures(&html)
        .map(|c| (decode_name(&c[1]), cover(&c[2]).unwrap_or_default()))
        .unwrap_or_default();
    Ok(SongListDetail {
        page: 1,
        limit: 10000,
        total: list.len() as u64,
        list,
        source: crate::SOURCE.into(),
        info: SongListInfo { name, img, desc: html_desc(&html), author: String::new(), play_count: String::new() },
    })
}

fn html_desc(html: &str) -> Option<String> {
    let prefix = r#"<div class="pc_specail_text pc_singer_tab_content" id="specailIntroduceWrap">"#;
    let rest = &html[html.find(prefix)? + prefix.len()..];
    Some(decode_name(&rest[..rest.find("</div>")?])).filter(|d| !d.trim().is_empty())
}

/// LX `getMusicInfos`: dedupe by hash, look up full song info 100 hashes per request.
pub(super) async fn music_infos(raw: &Value) -> Result<Vec<MusicInfo>> {
    let mut seen = HashSet::new();
    let hashes: Vec<Value> = raw
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| i.s("hash"))
        .filter(|h| !h.is_empty() && seen.insert(h.clone()))
        .map(|h| json!({ "hash": h }))
        .collect();
    let batches = try_join_all(hashes.chunks(100).map(|chunk| {
        let body = json!({
            "area_code": "1", "show_privilege": 1, "show_album_info": "1", "is_publish": "",
            "appid": 1005, "clientver": 11451, "mid": "1", "dfid": "-",
            "clienttime": now_ms() as u64, "key": CATALOGUE_KEY,
            "fields": "album_info,author_name,audio_info,ori_audio_name,base,songname",
            "data": chunk,
        });
        retry(3, move || {
            let body = body.clone();
            async move {
                let hdrs = [
                    ("KG-THash", "13a3164"),
                    ("KG-RC", "1"),
                    ("KG-Fake", "0"),
                    ("KG-RF", "00869891"),
                    ("User-Agent", "Android712-AndroidPhone-11451-376-0-FeeCacheUpdate-wifi"),
                    ("x-router", "kmr.service.kugou.com"),
                ];
                let res = post_json("https://gateway.kugou.com/v2/album_audio/audio", &body, &hdrs).await?;
                if res.get("error_code").and_then(Value::as_i64) != Some(0) {
                    bail!("kg album_audio error {}", res.s("error_code"));
                }
                Ok(res["data"].as_array().cloned().unwrap_or_default())
            }
        })
    }))
    .await
    .context("kg songlist song info")?;

    let mut ids = HashSet::new();
    Ok(batches
        .iter()
        .flatten()
        .filter_map(|s| s.get(0).filter(|v| v.is_object()))
        .filter(|item| ids.insert(item["audio_info"].s("audio_id")))
        .map(|item| {
            let a = &item["audio_info"];
            let al = &item["album_info"];
            let q = |ty, size: &str, hash: &str| Quality(ty, a.u(size), a.s(hash));
            song(
                RawSong {
                    song_id: a.s("audio_id"),
                    hash: a.s("hash"),
                    name: item.s("songname"),
                    singer: item.s("author_name"),
                    album: al.s("album_name"),
                    album_id: al.s("album_id"),
                    album_audio_id: a.s("audio_group_id"),
                    secs: a.u("timelength") / 1000,
                    pic: cover(&al.s("sizable_cover")),
                },
                [
                    q("128k", "filesize", "hash"),
                    q("320k", "filesize_320", "hash_320"),
                    q("flac", "filesize_flac", "hash_flac"),
                    q("flac24bit", "filesize_high", "hash_high"),
                ],
            )
        })
        .collect())
}

#[test]
fn invalid_playlist_error_hides_share_text() {
    let error = special_id("invalid-link?token=private-fixture").unwrap_err();
    assert!(!format!("{error:#}").contains("private-fixture"));
}
