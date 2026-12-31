// Modified by RLxMusic from LX Music Desktop songList.js. See NOTICE.
//! Metadata pages only. Do not evaluate page scripts or follow any media links.
use super::{cover, query, signature, song, Quality, RawSong, SOURCE};
use lx_core::{
    http::{get_json, ValueExt},
    regex::Regex,
    util::decode_name,
    *,
};
use std::{
    collections::VecDeque,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Default)]
struct Hint {
    id: String,
    global: String,
    total: u64,
    name: String,
    img: String,
    author: String,
    limit: u32,
}

static HINTS: LazyLock<Mutex<VecDeque<(Instant, Hint)>>> = LazyLock::new(Default::default);

fn save(hint: Hint) {
    let mut cache = HINTS.lock().unwrap();
    cache.retain(|(at, h)| h.id != hint.id && at.elapsed() < Duration::from_secs(3600));
    if cache.len() >= 128 {
        cache.pop_front();
    }
    cache.push_back((Instant::now(), hint));
}

fn hint(id: &str) -> Hint {
    HINTS
        .lock()
        .unwrap()
        .iter()
        .find(|(at, h)| h.id == id && at.elapsed() < Duration::from_secs(3600))
        .map(|(_, h)| h.clone())
        .unwrap_or_else(|| Hint {
            id: id.into(),
            ..Default::default()
        })
}

pub(super) fn remember(row: &Value) {
    let id = row.s("specialid");
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return;
    }
    let h = Hint {
        id,
        global: row.s("global_specialid"),
        total: row.u("songcount"),
        name: decode_name(&row.s("specialname")),
        img: cover(&row.s("imgurl")).unwrap_or_default(),
        author: decode_name(&row.s("username")),
        limit: 30,
    };
    save(h);
}

static DATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bdata\b["']?\s*[:=]\s*\["#).unwrap());
static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<script\b[^>]*>(.*?)</script\s*>"#).unwrap());
static COUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:songcount|song_count|songTotal|song_num)\b["']?\s*[:=]\s*["']?(\d{1,7})"#,
    )
    .unwrap()
});

fn first(row: &Value, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| row.s(k))
        .find(|v| !v.trim().is_empty())
        .unwrap_or_default()
}

fn track(row: &Value) -> Option<MusicInfo> {
    let hash = first(row, &["hash", "HASH", "hash_128"]);
    let song_id = row.s("audio_id");
    let title = first(row, &["songname", "audio_name", "name"]);
    if hash.is_empty() || song_id.is_empty() || title.is_empty() {
        return None;
    }
    let parts = title.split_once(" - ");
    let mut singer = first(row, &["singername", "author_name"]);
    if singer.is_empty() {
        singer = parts.map(|v| v.0.to_owned()).unwrap_or_default();
    }
    let name = if row.s("songname").is_empty() {
        parts.map(|v| v.1).unwrap_or(&title).to_owned()
    } else {
        title
    };
    let ms = row.u("timelength").max(row.u("timelen"));
    let q = |ty, bytes: &str, key: &str| Quality(ty, row.u(bytes), row.s(key));
    let qualities = [
        Quality(
            "128k",
            row.u("filesize").max(row.u("filesize_128")),
            hash.clone(),
        ),
        q("320k", "filesize_320", "hash_320"),
        q("flac", "filesize_flac", "hash_flac"),
        q("flac24bit", "filesize_high", "hash_high"),
    ];
    Some(song(
        RawSong {
            song_id,
            hash,
            name,
            singer,
            album: row.s("album_name"),
            album_id: row.s("album_id"),
            album_audio_id: row.s("album_audio_id"),
            secs: if ms > 0 { ms / 1000 } else { row.u("duration") },
            pic: None,
        },
        qualities.into_iter().filter(|q| !q.2.is_empty()),
    ))
}

fn result(h: &Hint, page: u32, list: Vec<MusicInfo>) -> SongListDetail {
    SongListDetail {
        page,
        limit: h.limit,
        total: h.total,
        list,
        source: SOURCE.into(),
        info: SongListInfo {
            name: h.name.clone(),
            img: h.img.clone(),
            author: h.author.clone(),
            ..Default::default()
        },
    }
}

pub(super) fn desktop(id: &str, html: &str) -> Option<SongListDetail> {
    let mut h = hint(id);
    for script in SCRIPT.captures_iter(html) {
        let body = &script[1];
        for marker in DATA.find_iter(body) {
            let mut stream = serde_json::Deserializer::from_str(&body[marker.end() - 1..])
                .into_iter::<Vec<Value>>();
            let Some(Ok(items)) = stream.next() else {
                continue;
            };
            let Some(row) = items.first() else { continue };
            let global = row.s("global_collection_id");
            if global.is_empty()
                || global == "0"
                || items.iter().any(|v| v.s("global_collection_id") != global)
            {
                continue;
            }
            if !h.global.is_empty()
                && h.global != "0"
                && h.global != global
                && row.s("collection_id") != id
            {
                continue;
            }
            let Some(list) = items.iter().map(track).collect::<Option<Vec<_>>>() else {
                continue;
            };
            h.global = global;
            h.limit = list.len() as u32;
            if h.total == 0 {
                h.total = COUNT
                    .captures(body)
                    .and_then(|c| c[1].parse().ok())
                    .unwrap_or(0);
            }
            h.total = h.total.max(list.len() as u64);
            let detail = result(&h, 1, list);
            save(h);
            return Some(detail);
        }
    }
    None
}

// The web catalogue may use an opaque card ID. Accept only an unambiguous
// collection identity supplied by the official detail page.
static GLOBAL_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""global_collection_id"\s*:\s*"([A-Za-z0-9_]{1,128})""#).unwrap()
});

pub(super) fn remember_web(id: &str, html: &str) -> bool {
    let mut matches = GLOBAL_ID.captures_iter(html);
    let Some(first) = matches.next() else {
        return false;
    };
    if &first[1] == "0" || matches.any(|other| other[1] != first[1]) {
        return false;
    }
    let mut h = hint(id);
    h.global = first[1].to_owned();
    h.limit = 30;
    h.total = COUNT
        .captures(html)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or_default();
    save(h);
    true
}

// Public web links use an opaque GCID, not the numeric special ID.
// Resolve only the requested card, never substitute another playlist.
fn web_hint(id: &str, response: &Value) -> Result<Hint> {
    let rows = response["data"]["list"]
        .as_array()
        .context("KG web identifier missing")?;
    let [row] = rows.as_slice() else {
        bail!("KG ambiguous web identifier")
    };
    let global = row.s("global_collection_id");
    if row.get("id").is_some() && row.s("id") != id
        || global.is_empty()
        || global == "0"
        || global.len() > 128
        || !global
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        bail!("KG unexpected web identifier");
    }
    Ok(Hint {
        id: id.into(),
        global,
        limit: 30,
        total: row.u("songcount").max(row.u("song_count")),
        name: decode_name(&row.s("specialname")),
        ..Default::default()
    })
}

pub(super) async fn web_collection(id: &str, page: u32) -> Result<SongListDetail> {
    if !id.starts_with("gcid_") || super::playlist_web::web_id(id) != Some(id) {
        bail!("KG invalid web identifier");
    }
    let mut h = hint(id);
    if h.global.is_empty() {
        let now = (lx_core::util::now_ms() / 1000).to_string();
        let params = [
            ("dfid", "-"),
            ("appid", "1005"),
            ("mid", "0"),
            ("clientver", "20109"),
            ("clienttime", &now),
            ("uuid", "-"),
        ];
        let body = json!({"ret_info":1,"data":[{"id":id,"id_type":2}]});
        let sign =
            super::signature_with_body(&params, super::songlist::CATALOGUE_KEY, &body.to_string());
        let url = format!(
            "https://t.kugou.com/v1/songlist/batch_decode?{}&signature={sign}",
            query(&params)
        );
        let value =
            lx_core::http::post_json(&url, &body, &[("Referer", "https://m.kugou.com/")]).await?;
        h = web_hint(id, &value)?;
    }
    fetch_page(h, page).await
}

pub(super) async fn next(id: &str, page: u32) -> Result<SongListDetail> {
    fetch_page(hint(id), page).await
}

async fn page_data(h: &Hint, page: u32) -> Result<Value> {
    if page == 0 || h.global.is_empty() || h.global == "0" || h.global.len() > 128 || h.limit == 0 {
        bail!("KG collection metadata unavailable");
    }
    let page_text = page.to_string();
    let limit = h.limit.to_string();
    let args = [
        ("specialid", "0"),
        ("need_sort", "1"),
        ("module", "CloudMusic"),
        ("clientver", "11409"),
        ("pagesize", &limit),
        ("global_collection_id", &h.global),
        ("userid", "0"),
        ("page", &page_text),
        ("type", "1"),
        ("area_code", "1"),
        ("appid", "1005"),
    ];
    let sign = signature(&args, super::songlist::CATALOGUE_KEY);
    let url = format!(
        "https://pubsongscdn.tx.kugou.com/v2/get_other_list_file?{}&signature={sign}",
        query(&args)
    );
    get_json(&url, &[]).await
}

// Some web cards have no count. Only advertise rows actually observed for
// the same collection, and ignore endpoints that repeat the current page.
fn extra_rows(global: &str, current: &[Value], next: &Value) -> usize {
    let Some(rows) = next["data"]["info"].as_array() else {
        return 0;
    };
    if rows.len() > current.len()
        || rows.iter().any(|row| {
            let id = row.s("global_collection_id");
            !id.is_empty() && id != global
        })
    {
        return 0;
    }
    let hash = |v: &Value| first(v, &["hash", "HASH", "hash_128"]).to_ascii_lowercase();
    if rows
        .iter()
        .any(|row| !hash(row).is_empty() && !current.iter().any(|prev| hash(prev) == hash(row)))
    {
        rows.len()
    } else {
        0
    }
}

async fn fetch_page(mut h: Hint, page: u32) -> Result<SongListDetail> {
    let response = page_data(&h, page).await?;
    let rows = &response["data"]["info"];
    let values = rows
        .as_array()
        .filter(|v| !v.is_empty())
        .context("KG collection page empty")?;
    if values
        .iter()
        .any(|v| !v.s("global_collection_id").is_empty() && v.s("global_collection_id") != h.global)
    {
        bail!("KG unexpected collection");
    }
    let list = match values.iter().map(track).collect::<Option<Vec<_>>>() {
        Some(list) if list.iter().all(|s| !s.meta.qualitys.is_empty()) => list,
        _ => super::songlist::music_infos(rows).await?,
    };
    if list.is_empty() {
        bail!("KG collection has no resolved tracks");
    }
    h.total = h
        .total
        .max(response["data"].u("total"))
        .max((page - 1) as u64 * h.limit as u64 + list.len() as u64);
    let end = u64::from(page) * u64::from(h.limit);
    if h.id.starts_with("gcid_")
        && h.total == end
        && values.len() == h.limit as usize
        && page < u32::MAX
    {
        let probe =
            lx_core::tokio::time::timeout(Duration::from_secs(3), page_data(&h, page + 1)).await;
        if let Ok(Ok(next)) = probe {
            h.total += extra_rows(&h.global, values, &next) as u64;
        }
    }
    let detail = result(&h, page, list);
    save(h);
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_page_lookahead_requires_new_tracks() {
        let current = [json!({"hash":"AA"}), json!({"hash":"BB"})];
        let payload = |hash: &str, id: &str| json!({"data":{"info":[{"hash":hash,"global_collection_id":id}]}});
        assert_eq!(extra_rows("1", &current, &payload("aa", "1")), 0);
        assert_eq!(extra_rows("1", &current, &payload("cc", "2")), 0);
        assert_eq!(extra_rows("1", &current, &payload("cc", "1")), 1);
        assert_eq!(extra_rows("1", &current, &json!({"data":{"info":[]}})), 0);
    }
    #[test]
    fn one_web_card_only() {
        let id = "gcid_test";
        let row = json!({"id":id,"global_collection_id":123,"songcount":88});
        let input = json!({"data":{"list":[row]}});
        let h = web_hint(id, &input).unwrap();
        assert_eq!((h.global.as_str(), h.total), ("123", 88));
        assert!(web_hint("gcid_wrong", &input).is_err());
        assert!(web_hint(id, &json!({"data":{"list":[row,row]}})).is_err());
        assert!(web_hint(id, &json!({"data":{"list":[{"global_collection_id":"0"}]}})).is_err());
    }
    #[test]
    fn web_identity_must_be_unambiguous() {
        assert!(!remember_web(
            "gcid_test",
            r#"{"global_collection_id":"1","nested":{"global_collection_id":"2"}}"#
        ));
        assert!(remember_web(
            "gcid_test",
            r#"{"global_collection_id":"123","songcount":40}"#
        ));
        assert_eq!(hint("gcid_test").total, 40);
    }
    #[test]
    fn page_matches_directory_and_does_not_count_hash_aliases() {
        remember(
            &json!({"specialid":98765,"songcount":105,"global_specialid":"fixture","specialname":"Fixture"}),
        );
        let rows:Vec<_>=(1..=30).map(|i|json!({"hash":format!("h{i}"),"HASH":format!("h{i}"),"audio_id":i,
        "global_collection_id":"fixture","songname":"test","singername":"artist","filesize":1234,"timelength":94000})).collect();
        let html = format!(
            r#"<script>var playlist={{ data : {0}, other:1 }}; ignored()</script>"#,
            json!(rows)
        );
        let page = desktop("98765", &html).unwrap();
        assert_eq!((page.list.len(), page.limit, page.total), (30, 30, 105));
        assert_eq!(page.list[0].id, "1_h1");
        assert_eq!(page.list[29].id, "30_h30");
        assert_eq!(page.info.name, "Fixture");
        assert!(desktop("98765", &html.replace("fixture", "other")).is_none());
        assert!(desktop("98765", "<script>var data = load()</script>").is_none());
        assert!(desktop("98765", &html.replace("data :", "recommendations :")).is_none());
    }
}
