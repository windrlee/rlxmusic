//! 多平台**并发**搜索 + 合并 —— `lx-core::aggregate` 的异步外壳。
//!
//! 对应上游 `aggregate.ts` 的 `searchAll` / `tipSearchAll` / `hotSearchAll`：
//! 五平台并发（`FuturesUnordered`，谁先回谁先占位），任何一个平台失败都**不影响**
//! 其余平台的合并结果（等价于 `Promise.allSettled`），只有全军覆没才报错。
//!
//! 合并顺序刻意保持**确定**：结果按 `SOURCES` 下标落位，再按 `SOURCES` 顺序
//! 交给 `merge_songs` —— 否则并发完成顺序会随机化列表项位置，点第 N 行会飘。

use crate::Service;
use crate::SOURCES;
use futures::stream::{FuturesUnordered, StreamExt};
use lx_core::aggregate::{merge_songs, order_sources, unique_strings, HealthMap};
use lx_core::{anyhow, bail, MusicInfo, Result, SearchResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// 平台健康度的持久化键。上游用 localStorage 的 `lx.platformHealth`；
/// 这里的 `Store` 只允许字母/数字/`_`/`-`，所以换成等价的 `lx-platform-health`。
pub const HEALTH_KEY: &str = "lx-platform-health";

/// `searchAll` 的返回：合并后的列表 + 每个平台的条数 + 失败的平台。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AggregatedSearch {
    /// 每个录音只留一份（其余同录音副本在 `alts` 里）。
    pub list: Vec<MusicInfo>,
    pub all_page: u32,
    /// 这一批结果对应的页码（回给 UI 做累加/去重用）。
    pub page: u32,
    pub total: u64,
    /// 平台 → 该平台返回的条数（给 UI 显示 “kw 6 · kg 0”）。
    pub counts: BTreeMap<String, usize>,
    /// 失败的平台与原因（不影响其他平台的结果）。
    pub failures: Vec<String>,
}

impl Service {
    /// 读取平台健康度（缺失/损坏都当空）。
    pub fn health(&self) -> HealthMap {
        self.store
            .get(HEALTH_KEY)
            .ok()
            .and_then(|v| serde_json::from_value::<HealthMap>(v).ok())
            .unwrap_or_default()
    }

    /// 记一次“这个平台上能不能拿到可播放链接”。播放/取链接成功后调用。
    pub fn note_playable(&self, source: &str, ok: bool) {
        if source == "local" {
            return;
        }
        let mut health = self.health();
        health.entry(source.to_string()).or_default().note(ok);
        if let Ok(v) = serde_json::to_value(&health) {
            let _ = self.store.set(HEALTH_KEY, &v); // 写失败只是少了个排序提示
        }
    }

    /// “先试哪个平台”：当前首选源能出链接的平台 + 历史成功率排序。
    /// 没有任何源时退回全部平台。
    pub fn prefer_sources(&self) -> Vec<String> {
        order_sources(&self.userapis.supported_sources(), &self.health())
    }

    /// 五平台并发搜索并合并。
    pub async fn search_all(&self, keyword: &str, page: u32, limit: u32) -> Result<AggregatedSearch> {
        let page = page.max(1);
        let limit = limit.clamp(1, 100);

        let mut pending = FuturesUnordered::new();
        for (index, source) in SOURCES.iter().enumerate() {
            let source = source.to_string();
            pending.push(async move {
                let r = self
                    .call(
                        "search",
                        json!({ "source": source, "keyword": keyword, "page": page, "limit": limit }),
                    )
                    .await
                    .and_then(|v| {
                        serde_json::from_value::<SearchResult>(v)
                            .map_err(|e| anyhow!("search/{source} 返回结构不对: {e}"))
                    });
                (index, source, r)
            });
        }

        // 先按平台下标落位，保证合并顺序与完成顺序无关。
        let mut slots: Vec<Option<SearchResult>> = vec![None; SOURCES.len()];
        let mut failures = Vec::new();
        let mut first_error: Option<String> = None;
        while let Some((index, source, r)) = pending.next().await {
            match r {
                Ok(result) => slots[index] = Some(result),
                Err(e) => {
                    let msg = format!("{source}: {e:#}");
                    first_error.get_or_insert_with(|| msg.clone());
                    failures.push(msg);
                }
            }
        }

        if slots.iter().all(Option::is_none) {
            bail!("{}", first_error.unwrap_or_else(|| "搜索失败".to_string()));
        }

        let mut counts = BTreeMap::new();
        let (mut all_page, mut total) = (1u32, 0u64);
        let mut lists: Vec<Vec<MusicInfo>> = Vec::with_capacity(slots.len());
        for (index, slot) in slots.into_iter().enumerate() {
            if let Some(result) = slot {
                counts.insert(SOURCES[index].to_string(), result.list.len());
                all_page = all_page.max(result.all_page.max(1));
                total = total.max(result.total);
                lists.push(result.list);
            }
        }

        Ok(AggregatedSearch {
            list: merge_songs(&lists, &self.prefer_sources()),
            all_page,
            page,
            total,
            counts,
            failures,
        })
    }

    /// 五平台联想词并发 + 交错去重，最多 8 条（上游一致）。
    pub async fn tip_search_all(&self, keyword: &str) -> Result<Vec<String>> {
        let lists = self.collect_strings(|source| {
            json!({ "source": source, "keyword": keyword })
        }, "tipSearch").await;
        Ok(unique_strings(&lists).into_iter().take(8).collect())
    }

    /// 五平台热搜并发 + 交错去重，最多 30 条（上游一致）。
    pub async fn hot_search_all(&self) -> Result<Vec<String>> {
        let lists = self.collect_strings(|source| json!({ "source": source }), "hotSearch").await;
        Ok(unique_strings(&lists).into_iter().take(30).collect())
    }

    /// 并发调 `cmd`，把每个平台的字符串列表按 `SOURCES` 顺序收集（失败当空）。
    async fn collect_strings(&self, args: impl Fn(&str) -> Value, cmd: &str) -> Vec<Vec<String>> {
        let mut pending = FuturesUnordered::new();
        // 借用 args（`impl Fn` 不是 Copy），FuturesUnordered 在本函数内 await 完就丢弃。
        let args = &args;
        for (index, source) in SOURCES.iter().enumerate() {
            let command = cmd.to_string();
            let source = source.to_string();
            pending.push(async move {
                let r = self
                    .call(&command, args(&source))
                    .await
                    .and_then(|v| serde_json::from_value::<Vec<String>>(v).map_err(|e| anyhow!("{e}")));
                (index, r.unwrap_or_default())
            });
        }
        let mut slots: Vec<Vec<String>> = vec![Vec::new(); SOURCES.len()];
        while let Some((index, list)) = pending.next().await {
            slots[index] = list;
        }
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_key_is_store_safe() {
        // `Store` 只接受字母数字/`_`/`-`；上游的 `lx.platformHealth`（带点）不能用。
        assert!(HEALTH_KEY.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    }
}
