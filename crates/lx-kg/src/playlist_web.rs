//! Read only public catalogue links and JSON data. Never run page scripts.
use crate::songlist::page_items;
use lx_core::{http::get_text, regex::Regex, util::decode_name, *};
use std::{collections::HashSet, sync::LazyLock};

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?is)<a\b([^>]*?)href\s*=\s*["'](?:https?:)?(?://www\.kugou\.com)?(?:/yy/special/single/([0-9]+|collection_[0-9_]+)\.html|/songlist/(gcid_[a-zA-Z0-9_]+)/?)(?:[?#][^"']*)?["']([^>]*)>(.*?)</a>"#
).unwrap()
});
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\btitle\s*=\s*["']([^"']+)["']"#).unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]*>").unwrap());

fn cards(html: &str) -> Vec<SongListItem> {
    let mut seen = HashSet::new();
    LINK.captures_iter(html)
        .filter_map(|m| {
            let id = m.get(2).or_else(|| m.get(3))?.as_str();
            let attrs = format!("{} {}", &m[1], &m[4]);
            let label = TITLE
                .captures(&attrs)
                .map(|c| c[1].to_owned())
                .unwrap_or_else(|| TAG.replace_all(&m[5], "").into_owned());
            let name = decode_name(label.trim());
            if name.is_empty() || !seen.insert(id.to_owned()) {
                return None;
            }
            Some(SongListItem {
                id: format!("id_{id}"),
                name,
                img: String::new(),
                author: String::new(),
                play_count: String::new(),
                desc: None,
                total: None,
                time: None,
                source: crate::SOURCE.into(),
            })
        })
        .collect()
}

pub(super) async fn directory(sort: &str, tag: &str, page: u32) -> Result<SongListPage> {
    let tag = if tag.is_empty() { "0" } else { tag };
    if ![sort, tag]
        .iter()
        .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    {
        bail!("invalid KG directory parameters");
    }
    let route = if (sort, tag, page) == ("5", "0", 1) {
        "html/special.html".into()
    } else {
        format!("special/index/{page}-{sort}-{tag}.html")
    };
    let html = get_text(&format!("https://www.kugou.com/yy/{route}"), &[]).await?;
    let list = cards(&html);
    if list.is_empty() {
        bail!("KG directory returned no playlists");
    }
    let limit = list.len() as u32;
    let next = html.contains(&format!(
        "/special/index/{}-{sort}-{tag}.html",
        page.saturating_add(1)
    ));
    let total = u64::from(page) * u64::from(limit) + u64::from(next);
    Ok(SongListPage {
        list,
        limit,
        total,
        page,
        source: crate::SOURCE.into(),
    })
}

pub(super) fn web_id(input: &str) -> Option<&str> {
    let id = input.trim().strip_prefix("id_").unwrap_or(input.trim());
    let id = id
        .strip_prefix("https://www.kugou.com/songlist/")
        .or_else(|| id.strip_prefix("https://www.kugou.com/yy/special/single/"))
        .unwrap_or(id);
    let id = id
        .split(['?', '#'])
        .next()?
        .trim_end_matches('/')
        .trim_end_matches(".html");
    if id.len() > 128 {
        return None;
    }
    if id
        .strip_prefix("gcid_")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        || id
            .strip_prefix("collection_")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'_'))
    {
        Some(id)
    } else {
        None
    }
}

pub(super) async fn page_html(id: &str) -> Result<String> {
    let route = if id.starts_with("gcid_") {
        format!("songlist/{id}/")
    } else {
        format!("yy/special/single/{id}.html")
    };
    get_text(&format!("https://www.kugou.com/{route}"), &[]).await
}

static STATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:window\.__INITIAL_STATE__\s*=\s*|<script\b[^>]*\bid=["']__NEXT_DATA__["'][^>]*>\s*)"#).unwrap()
});

pub(super) fn tracks(html: &str) -> Result<Value> {
    if let Ok(rows) = page_items(html) {
        return Ok(rows);
    }
    // Only inspect playlist fields. Unrelated recommendations are not tracks.
    for marker in STATE.find_iter(html) {
        let mut data =
            serde_json::Deserializer::from_str(&html[marker.end()..]).into_iter::<Value>();
        let Some(Ok(state)) = data.next() else {
            continue;
        };
        let root = state.pointer("/props/pageProps").unwrap_or(&state);
        for path in [
            "/playlist/tracks",
            "/playlist/songs",
            "/songList/list",
            "/songList/songs",
            "/songList",
        ] {
            let Some(rows) = root.pointer(path).and_then(Value::as_array) else {
                continue;
            };
            let items: Vec<_> = rows
                .iter()
                .filter_map(|row| {
                    ["hash", "Hash", "FileHash", "fileHash", "file_hash"]
                        .into_iter()
                        .find_map(|key| {
                            row.get(key)?
                                .as_str()
                                .filter(|value| !value.trim().is_empty())
                        })
                        .map(|hash| json!({"hash": hash}))
                })
                .collect();
            if !items.is_empty() {
                return Ok(Value::Array(items));
            }
        }
    }
    bail!("KG playlist missing track metadata")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires public KG website metadata"]
    async fn web_catalogue_live() {
        let page = directory("5", "", 1).await.expect("KG website directory");
        let id = page
            .list
            .iter()
            .filter_map(|item| web_id(&item.id))
            .find(|id| id.starts_with("gcid_"))
            .expect("missing KG web card");
        let first = super::super::collection::web_collection(id, 1)
            .await
            .unwrap_or_else(|_| panic!("KG web collection lookup failed"));
        assert!(
            !first.list.is_empty()
                && first
                    .list
                    .iter()
                    .all(|song| song.source == "kg" && !song.name.is_empty())
        );
        println!("KG_WEB rows={} total={}", first.list.len(), first.total);
        if first.total > first.limit as u64 {
            let second = super::super::collection::next(id, 2)
                .await
                .unwrap_or_else(|_| panic!("KG web second page failed"));
            assert!(second
                .list
                .iter()
                .any(|s| !first.list.iter().any(|t| t.id == s.id)));
            println!("KG_WEB page=2 rows={}", second.list.len());
        }
    }

    #[test]
    fn embedded_tracks_are_scoped_to_playlist() {
        let html = r#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"playlist":{"tracks":[{"file_hash":"abc"}]}}}}</script>"#;
        assert_eq!(tracks(html).unwrap(), json!([{"hash":"abc"}]));
        assert!(tracks(r#"window.__INITIAL_STATE__ = {"recommended":[{"hash":"abc"}]};"#).is_err());
        assert!(tracks("window.__INITIAL_STATE__ = load()").is_err());
    }

    #[test]
    fn parses_official_links_in_order() {
        let html = r#"<a href="/songlist/gcid_abc/"><img></a>
        <a href="https://www.kugou.com/songlist/gcid_abc/">A &amp; B</a>
        <a href="/songlist/gcid_abc/">duplicate</a>
        <a href="/yy/special/single/123.html" title="two"></a>
        <a href="//www.kugou.com/yy/special/single/collection_1_2_3.html">three</a>
        <a href="https://example.invalid/songlist/gcid_other/">foreign</a>"#;
        let list = cards(html);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, "A & B");
        assert_eq!(list[1].id, "id_123");
        assert_eq!(web_id(&list[2].id), Some("collection_1_2_3"));
        assert_eq!(
            web_id("https://www.kugou.com/songlist/gcid_abc/?q=1"),
            Some("gcid_abc")
        );
        assert!(web_id("gcid_foo/../bar").is_none());
    }
}
