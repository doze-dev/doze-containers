//! The order a group is woken in. What a container depends on, by Compose's label, comes before it; otherwise the older
//! comes first, for what was made first is what the later ones were made to use. But age is no more than a guess: only a
//! label says that a container does not need the one that is used, so all the others are woken before it.

use std::collections::BTreeSet;

use doze_fs::fs::Fs;

use super::super::Inner;
use crate::state::ContainerRecord;

const PROJECT: &str = "com.docker.compose.project";
const SERVICE: &str = "com.docker.compose.service";
/// `db:service_healthy:false,cache:service_started:false`
const DEPENDS_ON: &str = "com.docker.compose.depends_on";

/// What `id` needs among `ids`, by the labels: directly, or through others.
pub(super) fn needs<F: Fs>(inner: &Inner<F>, id: &str, ids: &[String]) -> BTreeSet<String> {
    let of = |id: &str| inner.store.containers.get(id);
    let mut needed = BTreeSet::new();
    let mut asked = vec![id.to_owned()];
    while let Some(record) = asked.pop().and_then(|id| of(&id)) {
        for other in ids.iter().filter_map(|id| of(id)) {
            if depends_on(record, other) && needed.insert(other.id.clone()) {
                asked.push(other.id.clone());
            }
        }
    }
    needed
}

/// `others`, which are oldest first, as those to wake before `id` and those to wake after it: those that depend on it,
/// directly or through others.
pub(super) fn around<F: Fs>(
    inner: &Inner<F>,
    id: &str,
    others: &[String],
) -> (Vec<String>, Vec<String>) {
    let ids = others.iter().map(String::as_str).chain([id]);
    let mut all: Vec<&ContainerRecord> = ids
        .filter_map(|id| inner.store.containers.get(id))
        .collect();
    all.sort_by_key(|c| (c.created_ms, &c.id));
    let mut after: BTreeSet<&str> = BTreeSet::new();
    loop {
        let found = after.len();
        for c in &all {
            let mut used = all.iter().filter(|o| o.id == id || after.contains(&*o.id));
            if c.id != id && used.any(|o| depends_on(c, o)) {
                after.insert(&c.id);
            }
        }
        if after.len() == found {
            break;
        }
    }
    let order = in_order(&all).into_iter().filter(|c| c.id != id);
    let (after, before): (Vec<_>, Vec<_>) = order.partition(|c| after.contains(&*c.id));
    let ids = |all: Vec<&ContainerRecord>| all.into_iter().map(|c| c.id.clone()).collect();
    (ids(before), ids(after))
}

fn label<'a>(record: &'a ContainerRecord, name: &str) -> Option<&'a str> {
    record.request.labels.get(name).map(String::as_str)
}

fn depends_on(record: &ContainerRecord, other: &ContainerRecord) -> bool {
    let project = label(record, PROJECT);
    let (Some(needs), Some(service)) = (label(record, DEPENDS_ON), label(other, SERVICE)) else {
        return false;
    };
    let mut services = needs.split(',').filter_map(|need| need.split(':').next());
    project.is_some() && project == label(other, PROJECT) && services.any(|s| s.trim() == service)
}

/// `all`, each after those of them it depends on, and otherwise as they were. In a circle the first goes first.
fn in_order<'a>(all: &[&'a ContainerRecord]) -> Vec<&'a ContainerRecord> {
    let mut left = all.to_vec();
    let mut order = Vec::with_capacity(all.len());
    while !left.is_empty() {
        let free = |c: &&ContainerRecord| {
            let mut needs = left.iter().filter(|o| o.id != c.id);
            !needs.any(|o| depends_on(c, o))
        };
        let next = left.iter().position(free).unwrap_or(0);
        order.push(left.remove(next));
    }
    order
}
