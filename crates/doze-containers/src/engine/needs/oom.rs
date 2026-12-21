//! `out-of-memory`: the kernel killed a container's process for want of memory. Said in words with the limit it met
//! and what to do, on every such exit (the engine already records `oom` per exit for Docker's inspect, and clients
//! show `ContainerView::oom`; this is the notice that comes to the person unasked).
//!
//! Which limit: the container's own (`docker run -m`, Compose's `mem_limit`) when it has one, else the memory the
//! engine lets all containers use together (the VM's ceiling on a Mac, the machine's on a Linux host). Taken back
//! when the container is removed, when a later run of it ends some other way, or when somebody starts it again (a
//! restart by its policy is not somebody: a container that is killed again and again keeps its notice).

use std::collections::BTreeMap;

use doze_containers_proto::ErrorCode;
use doze_fs::fs::Fs;

use super::super::{Engine, Inner, fault};
use crate::state::ContainerRecord;

/// The kernel killed a container's process for memory.
pub const OUT_OF_MEMORY: &str = "out-of-memory";

/// A size as a person reads it: whole MiB under a GiB, GiB with one decimal (none when whole) from there.
#[must_use]
pub fn size(bytes: u64) -> String {
    let mib = bytes >> 20;
    if mib < 1024 {
        return format!("{mib} MiB");
    }
    let tenths = (mib * 10 + 512) / 1024;
    if tenths.is_multiple_of(10) {
        format!("{} GiB", tenths / 10)
    } else {
        format!("{}.{} GiB", tenths / 10, tenths % 10)
    }
}

impl<F: Fs> Engine<F> {
    /// A container's process ended: an out-of-memory kill is said, any other ending takes back what was said of
    /// an earlier one.
    pub(crate) fn oom_noted(
        &self,
        inner: &mut Inner<F>,
        record: &ContainerRecord,
        code: i32,
        oom: bool,
    ) {
        let id = record.id.as_str();
        if !oom {
            self.need_over(inner, OUT_OF_MEMORY, id);
            return;
        }
        let own = u64::try_from(record.request.resources.memory).unwrap_or(0);
        let shared = u64::from(self.vm_size().memory_mb) << 20;
        let name = &record.name;
        let (limit, which, message, hint) = if own > 0 {
            (
                own,
                "container",
                format!(
                    "{name} ran out of memory: the kernel stopped it at its limit of {}",
                    size(own)
                ),
                "give it a higher memory limit (docker run -m, Compose's mem_limit) or make it use less",
            )
        } else if self.config.hosted {
            (
                shared,
                "host",
                format!("{name} ran out of memory: this machine had none left to give it"),
                "stop other containers or programs, or give it a memory limit so it alone is stopped",
            )
        } else {
            (
                shared,
                "vm",
                format!(
                    "{name} ran out of memory: all containers together may use {}, and that was used up",
                    size(shared)
                ),
                "stop other containers, give the engine more memory (doze containers settings memory 8g, or dzc \
                 settings memory 8g), or give it a memory limit so it alone is stopped",
            )
        };
        let mut why = fault(ErrorCode::Host, message);
        why.hint = Some(hint.to_owned());
        let facts: BTreeMap<String, String> = [
            ("container", name.clone()),
            ("exit_code", code.to_string()),
            ("limit", which.to_owned()),
            ("limit_bytes", limit.to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        self.need(inner, (OUT_OF_MEMORY, id), why, facts);
    }

    /// Somebody started the container again: what was said of its last run is over.
    pub(crate) fn oom_restarted(&self, inner: &mut Inner<F>, id: &str) {
        self.need_over(inner, OUT_OF_MEMORY, id);
    }
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_read_as_a_person_says_them() {
        assert_eq!(size(512 << 20), "512 MiB");
        assert_eq!(size(1 << 30), "1 GiB");
        assert_eq!(size(1536 << 20), "1.5 GiB");
        assert_eq!(size(27 << 30), "27 GiB");
        assert_eq!(size(0), "0 MiB");
    }
}
