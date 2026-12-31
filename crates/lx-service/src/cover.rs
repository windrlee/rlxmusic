//! Remote covers only. Local artwork and user files never enter this cache.
use crate::{audiocache::RETENTION, sniff_image};
use lx_core::{anyhow, bail, Result};
use std::{fs, path::Path, sync::LazyLock, time::SystemTime};

const MAX: usize = 8 * 1024 * 1024;
static CLIENT: LazyLock<Result<reqwest::Client>> =
    LazyLock::new(|| lx_core::public_net::client(true));

fn fresh(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age < RETENTION)
}

fn usable(bytes: &[u8]) -> bool {
    bytes.len() <= MAX && sniff_image(bytes).starts_with("image/")
}

fn real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

pub(super) fn prune(root: &Path) {
    let _ = remove_entries(root, false);
}

pub(super) fn clear(root: &Path) -> Result<()> {
    remove_entries(root, true)
}

fn remove_entries(root: &Path, all: bool) -> Result<()> {
    let dir = root.join("cache").join("img");
    if !real_dir(&root.join("cache")) || !real_dir(&dir) {
        return Ok(());
    }
    let entries = fs::read_dir(dir)?;
    let now = SystemTime::now();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(key) = name.to_str() else { continue };
        let key = key.strip_suffix(".part").unwrap_or(key);
        if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.is_file() && (all || meta.modified().is_ok_and(|t| !fresh(t, now))) {
            if let Err(e) = fs::remove_file(entry.path()) {
                if all && e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e.into());
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn load(root: &Path, url: reqwest::Url) -> Result<Vec<u8>> {
    let dir = root.join("cache").join("img");
    let path = dir.join(lx_core::util::md5_hex(url.as_str()));
    let cacheable = tokio::fs::create_dir_all(root.join("cache")).await.is_ok()
        && real_dir(&root.join("cache"))
        && tokio::fs::create_dir_all(&dir).await.is_ok()
        && real_dir(&dir);
    if cacheable {
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await {
            if meta.is_file()
                && meta.len() <= MAX as u64
                && meta.modified().is_ok_and(|t| fresh(t, SystemTime::now()))
            {
                if let Ok(data) = tokio::fs::read(&path).await {
                    if usable(&data) {
                        return Ok(data);
                    }
                }
            }
        }
    }
    let mut response = CLIENT
        .as_ref()
        .map_err(|_| anyhow!("封面客户端不可用"))?
        .get(url)
        .header("User-Agent", lx_core::http::UA_DESKTOP)
        .send()
        .await
        .map_err(|_| anyhow!("封面请求失败"))?;
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > MAX as u64)
    {
        bail!("封面响应无效");
    }
    let mut data = Vec::new();
    while let Some(part) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("封面读取失败"))?
    {
        if part.len() > MAX - data.len() {
            bail!("封面超过 8 MiB");
        }
        data.extend_from_slice(&part);
    }
    if !usable(&data) {
        bail!("封面格式无效");
    }
    if cacheable {
        let temp = path.with_extension("part");
        if let Ok(mut file) = tokio::fs::File::create_new(&temp).await {
            use tokio::io::AsyncWriteExt;
            let ok = file.write_all(&data).await.is_ok() && file.flush().await.is_ok();
            drop(file);
            if !ok || tokio::fs::rename(&temp, &path).await.is_err() {
                let _ = tokio::fs::remove_file(temp).await;
            }
        }
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_expiry_and_content() {
        let t = SystemTime::now();
        assert!(fresh(t, t));
        assert!(!fresh(t, t + RETENTION));
        assert!(!fresh(t + RETENTION, t));
        assert!(!usable(b"<html>"));
        assert!(usable(b"\x89PNG"));
    }

    #[tokio::test]
    async fn cover_hits_and_scoped_cleanup() {
        let root = std::env::temp_dir().join(format!("rlx-cover-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let dir = root.join("cache/img");
        fs::create_dir_all(&dir).unwrap();
        let url = reqwest::Url::parse("https://example.invalid/test").unwrap();
        let path = dir.join(lx_core::util::md5_hex(url.as_str()));
        fs::write(&path, b"GIF89a").unwrap();
        assert_eq!(load(&root, url).await.unwrap(), b"GIF89a");
        let other = dir.join("user.png");
        fs::write(&other, b"keep").unwrap();
        let part = path.with_extension("part");
        fs::write(&part, b"incomplete").unwrap();
        for p in [&path, &other, &part] {
            fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(SystemTime::now() - RETENTION - std::time::Duration::from_secs(2))
                .unwrap();
        }
        prune(&root);
        assert!(!path.exists());
        assert!(other.exists());
        assert!(!part.exists());
        fs::write(&path, b"GIF89a").unwrap();
        prune(&root);
        assert!(path.exists());
        clear(&root).unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }
}
