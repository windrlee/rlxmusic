//! Platform pagination counts records fetched, not unique records displayed.
#[derive(Default)]
pub(crate) struct Page {
    pub offset: u32,
    pub done: bool,
    pub error: Option<String>,
}

impl Page {
    pub fn append(&mut self, rows: &mut Vec<lx_core::Comment>, batch: Vec<lx_core::Comment>) {
        let mut seen: std::collections::HashSet<_> = rows.iter().map(|x| x.id.clone()).collect();
        self.offset = self.offset.saturating_add(20);
        let before = rows.len();
        rows.extend(
            batch
                .into_iter()
                .filter(|x| x.id.is_empty() || seen.insert(x.id.clone())),
        );
        self.done = before == rows.len();
    }
}

/// Reuse known comment ids without mutating the queue or persisting extra copies.
pub(crate) fn with_known_copies<'a>(
    current: &lx_core::MusicInfo,
    known: impl Iterator<Item = &'a lx_core::MusicInfo> + Clone,
) -> lx_core::MusicInfo {
    let mut song = current.clone();
    if song.source != "local" {
        for source in ["tx", "wy"] {
            if song.source == source
                || song
                    .alts
                    .iter()
                    .flatten()
                    .any(|s| s.source == source && lx_core::aggregate::same_recording(current, s))
            {
                continue;
            }
            if let Some(found) = known
                .clone()
                .find(|s| s.source == source && lx_core::aggregate::same_recording(current, s))
            {
                let mut copy = found.clone();
                copy.alts = None;
                song.alts.get_or_insert_with(Vec::new).push(copy);
            }
        }
    }
    song
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_lookup_reuses_history_without_mutating_queue() {
        let kw = lx_core::MusicInfo::online("kw", "1", "歌名", "歌手");
        let tx = lx_core::MusicInfo::online("tx", "2", "歌名", "歌手");
        let copy = with_known_copies(&kw, std::iter::once(&tx));
        assert_eq!(copy.alts.unwrap()[0].id, tx.id);
        assert!(kw.alts.is_none());
    }

    #[test]
    fn overlapping_comment_pages_advance_and_tabs_are_independent() {
        let row = |id: &str| {
            serde_json::from_value(serde_json::json!({"id": id, "text":"test"})).unwrap()
        };
        let mut tabs = [Page::default(), Page::default()];
        let mut rows = vec![row("a")];
        tabs[0].offset = 20;
        tabs[0].append(&mut rows, vec![row("a"), row("b"), row("b")]);
        assert_eq!(rows.len(), 2);
        assert_eq!(tabs[0].offset, 40);
        tabs[0].append(&mut rows, vec![row("b")]);
        assert!(tabs[0].done);
        assert!(!tabs[1].done);
    }
}
