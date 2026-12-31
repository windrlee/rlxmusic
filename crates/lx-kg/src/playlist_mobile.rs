//! Mobile metadata is paginated. Keep the server's page size and total.
use super::songlist::music_infos;
use crate::{song, Quality, RawSong};
use lx_core::{
    http::{get_json, ValueExt},
    util::decode_name,
    *,
};

fn parse(body: &Value, page: u32) -> Result<(&Value, u32, u64)> {
    let data = &body["list"]["list"];
    let rows = &data["info"];
    let count = rows.as_array().map_or(0, Vec::len);
    if count == 0
        || !rows
            .as_array()
            .unwrap()
            .iter()
            .any(|r| !r.s("hash").is_empty())
    {
        bail!("KG mobile playlist missing tracks");
    }
    let limit = body.u("pagesize").max(count as u64).min(u32::MAX as u64) as u32;
    let reported = body.u("page").max(data.u("page"));
    if reported != 0 && reported != u64::from(page) {
        bail!("KG unexpected playlist page");
    }
    let start = u64::from(page.saturating_sub(1)) * u64::from(limit);
    let total = data.u("total").max(body["info"]["list"].u("songcount"));
    if total != 0 && start >= total {
        bail!("KG playlist page past end");
    }
    Ok((rows, limit, total.max(start + count as u64)))
}

// Fully populated mobile rows need no lookup against another host.
fn mobile_song(row: &Value) -> Option<MusicInfo> {
    let song_id = row.s("audio_id");
    let hash = row.s("hash");
    let file = row.s("filename");
    let (singer, name) = file.split_once(" - ").unwrap_or(("", &file));
    if song_id.is_empty() || song_id == "0" || hash.is_empty() || name.trim().is_empty() {
        return None;
    }
    let quality = |ty, bytes: &str, key: &str| Quality(ty, row.u(bytes), row.s(key));
    Some(song(
        RawSong {
            song_id,
            hash,
            name: name.trim().into(),
            singer: singer.trim().into(),
            album: row.s("album_name"),
            album_id: row.s("album_id"),
            album_audio_id: row.s("album_audio_id"),
            secs: row.u("duration"),
            pic: None,
        },
        [
            quality("128k", "filesize", "hash"),
            quality("320k", "320filesize", "320hash"),
            quality("flac", "sqfilesize", "sqhash"),
        ]
        .into_iter()
        .filter(|q| !q.2.is_empty()),
    ))
}

pub(super) async fn detail(sid: &str, page: u32) -> Result<SongListDetail> {
    let page = page.max(1);
    let suffix = if page == 1 {
        String::new()
    } else {
        format!("&page={page}")
    };
    let url = format!("https://m.kugou.com/plist/list/{sid}");
    let request = |slash: &str| {
        let url = format!("{url}{slash}?json=true{suffix}");
        async move {
            let data = get_json(&url, &[])
                .await
                .context("KG mobile detail request")?;
            parse(&data, page)?;
            Ok::<_, Error>(data)
        }
    };
    let body = match request("").await {
        Ok(data) => data,
        Err(primary) => match request("/").await {
            Ok(data) => data,
            Err(_) => return Err(primary),
        },
    };
    let (rows, limit, total) = parse(&body, page)?;
    let meta = &body["info"]["list"];
    if !meta.s("specialid").is_empty() && meta.s("specialid") != sid {
        bail!("KG playlist mismatch");
    }
    let list = match rows
        .as_array()
        .unwrap()
        .iter()
        .map(mobile_song)
        .collect::<Option<Vec<_>>>()
    {
        Some(list) => list,
        None => music_infos(rows).await?,
    };
    if list.is_empty() {
        bail!("KG mobile playlist has no resolved tracks");
    }
    Ok(SongListDetail {
        list,
        total,
        limit,
        page,
        source: crate::SOURCE.into(),
        info: SongListInfo {
            name: decode_name(&meta.s("specialname")),
            img: crate::cover(&meta.s("imgurl")).unwrap_or_default(),
            author: decode_name(&meta.s("nickname")),
            ..Default::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_mobile_metadata_without_secondary_request() {
        let row = json!({"audio_id":42,"filename":"one - two - three","hash":"abc","duration":61,"filesize":1234});
        let song = mobile_song(&row).unwrap();
        assert_eq!(song.id, "42_abc");
        assert_eq!(song.name, "two - three");
        assert_eq!(song.singer, "one");
        assert!(mobile_song(&json!({"hash":"abc"})).is_none());
    }

    #[test]
    fn partial_playlist_keeps_total_and_checks_page() {
        let body =
            json!({"pagesize":30,"list":{"list":{"page":2,"info":[{"hash":"abc"}],"total":31}}});
        let (_, limit, total) = parse(&body, 2).unwrap();
        assert_eq!((limit, total), (30, 31));
        assert!(parse(&body, 1).is_err());
        assert!(parse(&json!({"list":{"list":{"info":[{}]}}}), 1).is_err());
    }
}
