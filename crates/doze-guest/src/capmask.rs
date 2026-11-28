//! Capability sets as the bit masks the kernel takes.

use doze_runspec::{Capability, CapabilitySets};

/// The five sets as masks: bit `n` is the capability numbered `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CapMasks {
    /// The bounding set.
    pub bounding: u64,
    /// The effective set.
    pub effective: u64,
    /// The permitted set.
    pub permitted: u64,
    /// The inheritable set.
    pub inheritable: u64,
    /// The ambient set.
    pub ambient: u64,
}

/// One list as a mask. A capability numbered past 63 cannot exist and is left out.
#[must_use]
pub fn mask(caps: &[Capability]) -> u64 {
    caps.iter().fold(0, |bits, cap| {
        bits | 1u64.checked_shl(u32::from(cap.number())).unwrap_or(0)
    })
}

/// The plan's sets as masks.
#[must_use]
pub fn masks(sets: &CapabilitySets) -> CapMasks {
    CapMasks {
        bounding: mask(&sets.bounding),
        effective: mask(&sets.effective),
        permitted: mask(&sets.permitted),
        inheritable: mask(&sets.inheritable),
        ambient: mask(&sets.ambient),
    }
}

/// The capabilities to drop from a bounding set that goes up to `last` (the kernel's `cap_last_cap`), so that
/// exactly `keep` is left.
#[must_use]
pub fn to_drop(keep: u64, last: u32) -> Vec<u32> {
    (0..=last.min(63))
        .filter(|n| keep & (1u64 << n) == 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use doze_runspec::capability_sets;

    #[test]
    fn dockers_default_mask_is_the_well_known_one() {
        // `CapBnd: 00000000a80425fb` is what `docker run alpine grep Cap /proc/self/status` prints.
        let sets = capability_sets(&Capability::defaults(), 0);
        let m = masks(&sets);
        assert_eq!(m.bounding, 0xa804_25fb);
        assert_eq!(m.effective, 0xa804_25fb);
        assert_eq!(m.permitted, 0xa804_25fb);
        assert_eq!((m.inheritable, m.ambient), (0, 0));
        let user = masks(&capability_sets(&Capability::defaults(), 1000));
        assert_eq!(
            (user.bounding, user.effective, user.permitted),
            (0xa804_25fb, 0, 0)
        );
    }

    #[test]
    fn everything_not_kept_is_dropped() {
        assert_eq!(mask(&Capability::all()), (1 << 41) - 1);
        let drop = to_drop(0xa804_25fb, 40);
        assert_eq!(drop.len(), 41 - 14);
        assert!(drop.contains(&21) && !drop.contains(&0));
        assert_eq!(to_drop(u64::MAX, 40), Vec::<u32>::new());
        assert_eq!(to_drop(0, 2), vec![0, 1, 2]);
        assert_eq!(to_drop(0, 200).len(), 64);
    }
}
