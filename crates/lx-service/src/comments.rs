use super::Service;
use lx_core::{aggregate::same_recording, anyhow, bail, CommentResult, MusicInfo, Result};
use serde_json::json;
use std::time::Duration;

fn platforms(song: &MusicInfo) -> [&'static str; 2] {
    match song.source.as_str() {
        "wy" => ["wy", "tx"],
        "tx" => ["tx", "wy"],
        _ if alternate(song, "tx").is_none() && alternate(song, "wy").is_some() => ["wy", "tx"],
        _ => ["tx", "wy"],
    }
}

fn matches(song: &MusicInfo, item: &MusicInfo, platform: &str) -> bool {
    item.source == platform
        && !song.name.trim().is_empty()
        && !song.singer.trim().is_empty()
        && same_recording(song, item)
}

fn alternate<'a>(song: &'a MusicInfo, platform: &str) -> Option<&'a MusicInfo> {
    song.alts
        .as_ref()?
        .iter()
        .find(|s| matches(song, s, platform))
}

impl Service {
    async fn comment_candidate(
        &self,
        song: &MusicInfo,
        platform: &str,
    ) -> Result<Option<MusicInfo>> {
        if song.source == platform {
            return Ok(Some(song.clone()));
        }
        if let Some(item) = alternate(song, platform) {
            return Ok(Some(item.clone()));
        }
        if song.name.trim().is_empty() || song.singer.trim().is_empty() {
            return Ok(None);
        }
        let keyword = song.name.trim();
        let results = match platform {
            "tx" => lx_tx::search(keyword, 1, 20).await?,
            "wy" => {
                if let Ok(items) = lx_wy::comment_suggestions(keyword).await {
                    if let Some(item) = items.into_iter().find(|s| matches(song, s, platform)) {
                        return Ok(Some(item));
                    }
                }
                lx_wy::search(keyword, 1, 20).await?
            }
            _ => return Ok(None),
        };
        Ok(results
            .list
            .into_iter()
            .find(|s| matches(song, s, platform)))
    }

    /// Return the actual platform song for all subsequent pages. Never replace
    /// the queue entry or pass a platform-specific id to a different service.
    pub async fn recording_comments(&self, song: &MusicInfo) -> Result<(MusicInfo, CommentResult)> {
        if song.source == "local" {
            bail!("本地音乐没有评论");
        }
        let mut recent = None;
        let mut failures = Vec::new();
        for platform in platforms(song) {
            let attempt = async {
                let Some(item) = self.comment_candidate(song, platform).await? else {
                    return Ok::<_, lx_core::Error>(None);
                };
                let page = self
                    .call("comment", json!({ "info": item, "limit": 20 }))
                    .await?;
                Ok(Some((item, serde_json::from_value::<CommentResult>(page)?)))
            };
            match tokio::time::timeout(Duration::from_secs(10), attempt).await {
                Ok(Ok(Some((item, page)))) => {
                    if !page.hot.is_empty() {
                        return Ok((item, page));
                    }
                    if recent.is_none() && !page.new.is_empty() {
                        recent = Some((item, page));
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => failures.push(format!("{platform}: {e:#}")),
                Err(_) => failures.push(format!("{platform}: timeout")),
            }
        }
        #[cfg(test)]
        for failure in &failures {
            eprintln!("comment lookup: {failure}");
        }
        recent.ok_or_else(|| {
            if !failures.is_empty() {
                anyhow!("评论平台暂时无法响应，请稍后重试")
            } else {
                anyhow!("未找到这首歌的同版本评论")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(platform: &str) -> MusicInfo {
        MusicInfo {
            id: format!("{platform}_123"),
            source: platform.into(),
            name: "测试歌曲".into(),
            singer: "测试歌手".into(),
            interval: Some("04:10".into()),
            meta: lx_core::MusicMeta {
                song_id: "123".into(),
                ..Default::default()
            },
            alts: None,
        }
    }

    #[test]
    fn reuse_matching_platform_ids_without_changing_playback() {
        let mut kw = song("kw");
        assert_eq!(platforms(&kw), ["tx", "wy"]);
        kw.alts = Some(vec![song("wy")]);
        assert_eq!(platforms(&kw), ["wy", "tx"]);
        kw.alts.as_mut().unwrap().push(song("tx"));
        assert_eq!(alternate(&kw, "tx").unwrap().id, "tx_123");
        assert_eq!(kw.id, "kw_123");
        assert_eq!(platforms(&song("wy")), ["wy", "tx"]);
    }

    #[test]
    fn reject_different_versions_singers_and_durations() {
        let kw = song("kw");
        let mut tx = song("tx");
        tx.name.push_str(" (Live)");
        assert!(!matches(&kw, &tx, "tx"));
        tx = song("tx");
        tx.singer = "另一位歌手".into();
        assert!(!matches(&kw, &tx, "tx"));
        tx = song("tx");
        tx.interval = Some("04:16".into());
        assert!(!matches(&kw, &tx, "tx"));
    }

    #[tokio::test]
    async fn prefer_hot_to_recent_and_keep_the_selected_platform_for_paging() {
        let dir = std::env::temp_dir().join(format!("lx-comment-test-{}", std::process::id()));
        let svc = Service::new(dir.clone()).unwrap();
        let mut kw = song("kw");
        kw.alts = Some(vec![song("tx"), song("wy")]);
        let item = |id: &str| {
            serde_json::from_value::<lx_core::Comment>(json!({"id":id,"text":"test"})).unwrap()
        };
        {
            let mut cache = svc.comment_cache.lock().unwrap();
            cache.insert(
                "tx|tx_123|20|0".into(),
                (std::time::Instant::now(), CommentResult {
                    new: vec![item("recent")],
                    ..Default::default()
                }),
            );
            for offset in [0, 20] {
                cache.insert(
                    format!("wy|wy_123|20|{offset}"),
                    (std::time::Instant::now(), CommentResult {
                        hot: vec![item(&offset.to_string())],
                        ..Default::default()
                    }),
                );
            }
        }
        let (selected, first) = svc.recording_comments(&kw).await.unwrap();
        assert_eq!(first.hot[0].id, "0");
        assert_eq!(selected.source, "wy");
        let second = svc
            .call("comment", json!({"info": selected, "offset":20}))
            .await
            .unwrap();
        assert_eq!(second["hot"][0]["id"], "20");
        drop(svc);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    #[ignore = "requires live platform search and comment endpoints"]
    async fn live_cross_platform_comments() {
        let dir = std::env::temp_dir().join(format!("lx-comment-live-{}", std::process::id()));
        let svc = Service::new(dir.clone()).unwrap();
        let kw = MusicInfo::online("kw", "example", "晴天", "周杰伦");
        let result = svc.recording_comments(&kw).await;
        drop(svc);
        let _ = std::fs::remove_dir_all(dir);
        let (selected, page) = result.unwrap();
        println!(
            "kw -> {}: hot={}, recent={}",
            selected.source,
            page.hot.len(),
            page.new.len()
        );
        assert!(!page.hot.is_empty());
    }
}
