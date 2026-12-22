//! A container's CPU limits against a VM that has fewer CPUs than when the container was made.
//!
//! A limit is checked when a container is created, against the VM as it is then (`--cpus 8` is refused on a VM
//! of six). The VM's count changes afterwards: a setting, or the engine's own default. A container that exists
//! must keep starting, so the limits of an existing record are brought within the VM it starts in; a new create
//! is refused as before.

use doze_runspec::Resources;

const NANO: i64 = 1_000_000_000;

/// Brings `resources` within a VM of `cpus` CPUs and says what was changed, in words for the container's log.
/// A limit above the VM becomes the VM; a set of CPUs keeps those that exist, and names none (every CPU) if
/// none of them does. `None`: nothing had to change.
pub(crate) fn fit(resources: &mut Resources, cpus: u32) -> Option<String> {
    let mut said = Vec::new();
    let most = i64::from(cpus).saturating_mul(NANO);
    if resources.nano_cpus > most {
        let asked = resources.nano_cpus;
        resources.nano_cpus = most;
        said.push(format!(
            "it was made with a limit of {}.{:02} CPUs and runs with {cpus}",
            asked / NANO,
            asked % NANO / (NANO / 100)
        ));
    }
    if let Some(kept) = within(&resources.cpuset_cpus, cpus) {
        let asked = std::mem::replace(&mut resources.cpuset_cpus, kept);
        said.push(if resources.cpuset_cpus.is_empty() {
            format!("it was made for CPUs {asked}, none of which is there, and runs on all")
        } else {
            format!(
                "it was made for CPUs {asked} and runs on {}",
                resources.cpuset_cpus
            )
        });
    }
    if said.is_empty() {
        return None;
    }
    Some(format!(
        "doze: the VM has {cpus} CPUs now: {}\n",
        said.join("; ")
    ))
}

/// The CPUs of `set` (`0-2,4`) that a VM of `cpus` has, written the same way; `None` when all of them are
/// there, or the set is not one this reads (the plan then says so).
fn within(set: &str, cpus: u32) -> Option<String> {
    if set.is_empty() {
        return None;
    }
    let mut kept = Vec::new();
    let mut cut = false;
    for part in set.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let first: u32 = first.trim().parse().ok()?;
        let last: u32 = last.trim().parse().ok()?;
        if first > last {
            return None;
        }
        if last < cpus {
            kept.push(part.trim().to_owned());
            continue;
        }
        cut = true;
        let top = cpus.checked_sub(1);
        match top {
            Some(top) if first == top => kept.push(first.to_string()),
            Some(top) if first < top => kept.push(format!("{first}-{top}")),
            _ => {}
        }
    }
    cut.then(|| kept.join(","))
}

#[cfg(test)]
mod tests {
    use doze_runspec::Resources;

    use super::fit;

    fn fitted(nano_cpus: i64, cpuset: &str, cpus: u32) -> (i64, String, Option<String>) {
        let mut resources = Resources {
            nano_cpus,
            cpuset_cpus: cpuset.to_owned(),
            ..Resources::default()
        };
        let said = fit(&mut resources, cpus);
        (resources.nano_cpus, resources.cpuset_cpus, said)
    }

    #[test]
    fn limits_the_vm_can_give_are_left_alone() {
        assert_eq!(fitted(0, "", 6), (0, String::new(), None));
        assert_eq!(
            fitted(6_000_000_000, "0-5", 6),
            (6_000_000_000, "0-5".into(), None)
        );
        assert_eq!(
            fitted(500_000_000, "1,3", 4),
            (500_000_000, "1,3".into(), None)
        );
    }

    #[test]
    fn a_limit_above_the_vm_becomes_the_vm_and_is_said() {
        let (nano, _, said) = fitted(8_000_000_000, "", 6);
        assert_eq!(nano, 6_000_000_000);
        assert_eq!(
            said.unwrap(),
            "doze: the VM has 6 CPUs now: it was made with a limit of 8.00 CPUs and runs with 6\n"
        );
    }

    #[test]
    fn a_set_keeps_the_cpus_that_exist_and_none_left_means_all() {
        assert_eq!(fitted(0, "0-7", 6).1, "0-5");
        assert_eq!(fitted(0, "0-2,4,6-7", 6).1, "0-2,4");
        assert_eq!(fitted(0, "0,5-7", 6).1, "0,5");
        assert_eq!(fitted(0, "4-7", 5).1, "4");
        let (_, set, said) = fitted(0, "6,7", 6);
        assert_eq!(set, "", "no CPU named: every CPU");
        assert!(said.unwrap().contains("none of which is there"));
    }

    #[test]
    fn a_set_that_does_not_read_is_left_for_the_plan_to_refuse() {
        assert_eq!(fitted(0, "a-b", 6), (0, "a-b".into(), None));
    }
}
