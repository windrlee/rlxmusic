//! Explicit live smoke tests. Never import scripts or request lyrics or audio.
use lx_core::Result;
use std::time::Duration;

fn category(error: &lx_core::Error) -> &'static str {
    let description = format!("{error:#}").to_lowercase();
    if description.contains("dns") || description.contains("lookup address") {
        "DNS"
    } else if description.contains("certificate") || description.contains("tls") {
        "TLS"
    } else if description.contains("mg endpoint timeout") {
        "ENDPOINT_TIMEOUT"
    } else if description.contains("kg web identifier") {
        "WEB_ID"
    } else if description.contains("timed out") || description.contains("timeout") {
        "TIMEOUT"
    } else if description.contains("connect") {
        "CONNECT"
    } else if description.contains("kg mobile detail request") {
        "MOBILE_RESPONSE"
    } else if description.contains("kg mobile playlist missing") {
        "MOBILE_TRACKS"
    } else if description.contains("kg playlist missing track metadata") {
        "WEB_TRACKS"
    } else if description.contains("kg songlist song info") {
        "TRACK_LOOKUP"
    } else if description.starts_with("tx search: code ") {
        // Only the numeric pair constructed by the adapter. Never print a raw payload.
        if let Some(pair) = description.strip_prefix("tx search: code ") {
            if pair.len() <= 60 && pair.chars().all(|c| "some()n /-0123456789".contains(c)) {
                println!("METADATA_STAGE tx search status={pair}");
            }
        }
        "SEARCH_CODE"
    } else if description.contains("tx search: invalid") {
        "SEARCH_PAYLOAD"
    } else {
        "HTTP_OR_PAYLOAD"
    }
}

async fn check<T>(
    platform: &str,
    operation: &str,
    future: impl std::future::Future<Output = Result<T>>,
    count: impl FnOnce(&T) -> usize,
) -> bool {
    let start = std::time::Instant::now();
    let (status, size) = match tokio::time::timeout(Duration::from_secs(25), future).await {
        Err(_) => ("TIMEOUT", 0),
        Ok(Err(e)) => (category(&e), 0),
        Ok(Ok(value)) => {
            let size = count(&value);
            (if size == 0 { "EMPTY" } else { "OK" }, size)
        }
    };
    println!(
        "METADATA {platform} {operation} {status} {size} {}ms",
        start.elapsed().as_millis()
    );
    status == "OK"
}

macro_rules! platform {
    ($name:ident,$adapter:ident) => {
        #[tokio::test]
        #[ignore = "requires live metadata endpoints"]
        async fn $name() {
            use $adapter as api;
            let code = stringify!($name);
            let valid = |s: &lx_core::MusicInfo| !s.name.trim().is_empty() && s.source == code;
            let mut ok = check(code, "search", api::search("hello", 1, 10), |v| {
                v.list.iter().filter(|s| valid(s)).count()
            })
            .await;
            ok &= check(code, "suggest", api::tip_search("hello"), |v| {
                v.iter().filter(|s| !s.trim().is_empty()).count()
            })
            .await;
            ok &= check(code, "hot", api::hot_search(), |v| {
                v.iter().filter(|s| !s.trim().is_empty()).count()
            })
            .await;
            // A locally supplied chart directory alone must never count as a live success.
            ok &= check(
                code,
                "chart",
                async {
                    let charts = api::leaderboards().await?;
                    let id = &charts
                        .first()
                        .ok_or_else(|| lx_core::anyhow!("empty charts"))?
                        .bangid;
                    api::leaderboard_list(id, 1).await
                },
                |v| v.list.iter().filter(|s| valid(s)).count(),
            )
            .await;
            ok &= check(
                code,
                "playlist",
                async {
                    let sorts = api::songlist_sorts();
                    let sort = &sorts
                        .first()
                        .ok_or_else(|| lx_core::anyhow!("empty sorts"))?
                        .id;
                    let lists = api::songlist_list(sort, "", 1).await.inspect_err(|e| {
                        println!("METADATA_STAGE {code} directory {}", category(e));
                    })?;
                    println!("METADATA_STAGE {code} directory count={}", lists.list.len());
                    let id = &lists
                        .list
                        .first()
                        .ok_or_else(|| lx_core::anyhow!("empty playlists"))?
                        .id;
                    if code == "kg" {
                        let kind = if id.starts_with("id_gcid_") {
                            "web"
                        } else if id.starts_with("id_collection_") {
                            "collection"
                        } else {
                            "numeric"
                        };
                        println!("METADATA_STAGE kg detail route={kind}");
                    }
                    let first = api::songlist_detail(id, 1).await.inspect_err(|e| {
                        println!("METADATA_STAGE {code} detail {}", category(e));
                    })?;
                    if code == "kg" {
                        let limit = u64::from(first.limit.max(1));
                        let total = first.total;
                        println!("METADATA_STAGE kg first rows={} total={total} limit={limit}", first.list.len());
                        if lists.list[0].total.is_some_and(|n| n > total) {
                            return Err(lx_core::anyhow!("KG truncated count"));
                        }
                        let mut ids = std::collections::HashSet::new();
                        ids.extend(first.list.iter().map(|s| s.id.clone()));
                        for page in 2..=total.div_ceil(limit).min(4) as u32 {
                            let next = api::songlist_detail(id, page).await.inspect_err(|e| {
                                println!("METADATA_STAGE kg page={page} {}", category(e));
                            })?;
                            let before = ids.len();
                            ids.extend(next.list.iter().filter(|s| valid(s)).map(|s| s.id.clone()));
                            println!("METADATA_STAGE kg page={page} rows={} distinct={}", next.list.len(), ids.len());
                            if next.page != page || ids.len() == before || next.total < total {
                                return Err(lx_core::anyhow!("KG invalid next page"));
                            }
                        }
                    }
                    Ok(first)
                },
                |v| v.list.iter().filter(|s| valid(s)).count(),
            )
            .await;
            assert!(ok, "metadata checks failed for {}", code);
        }
    };
}
platform!(kw, lx_kw);
platform!(kg, lx_kg);
platform!(tx, lx_tx);
platform!(wy, lx_wy);
platform!(mg, lx_mg);
