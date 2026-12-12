//! What the fake agent answers to `list-dir` and `read-file`: the writable layer's paths, as `archive-get` has them.

use doze_containers_proto::files::{DirEntry, DirListing, EntryKind, FileChunk, ReadFile};
use doze_containers_proto::guest::Answer;
use doze_containers_proto::{ErrorCode, Fault};

use super::State;

/// The entries directly under `path`.
pub(super) fn listing_of(state: &State, path: &str) -> DirListing {
    let under = format!("{}/", path.trim_end_matches('/'));
    let entries: Vec<DirEntry> = state
        .writable
        .iter()
        .filter_map(|(p, _, contents)| {
            let name = p.strip_prefix(&under)?;
            (!name.contains('/')).then(|| DirEntry {
                name: name.to_owned(),
                kind: if contents.is_some() {
                    EntryKind::File
                } else {
                    EntryKind::Dir
                },
                size: contents.as_ref().map_or(0, |c| c.len() as u64),
                mode: 0o644,
                mtime_secs: 0,
                link: None,
                leads_to: None,
            })
        })
        .collect();
    DirListing {
        path: path.to_owned(),
        total: u32::try_from(entries.len()).unwrap_or(u32::MAX),
        entries,
    }
}

/// Part of the file at the asked path.
pub(super) fn chunk_of(state: &State, ask: &ReadFile) -> Result<Answer, Fault> {
    let contents = state
        .writable
        .iter()
        .find_map(|(p, _, c)| (p == &ask.path).then_some(c.as_ref()).flatten())
        .ok_or_else(|| Fault::new(ErrorCode::NotFound, "no such file"))?;
    let from = usize::try_from(ask.offset)
        .unwrap_or(usize::MAX)
        .min(contents.len());
    let to = from.saturating_add(ask.length as usize).min(contents.len());
    Ok(Answer::Chunk(FileChunk {
        path: ask.path.clone(),
        size: contents.len() as u64,
        mtime_secs: 0,
        mtime_nanos: 0,
        offset: ask.offset,
        bytes: contents.get(from..to).unwrap_or_default().to_vec(),
    }))
}
