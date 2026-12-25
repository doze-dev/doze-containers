//! The parts of `cargo xtask mac-check` (`mac_check.rs` runs them): what each of CI's macOS jobs was, until CI had none.
//! `.githooks/pre-push` asks for them by the planner's list (`MAC_CHECKS` in `tools/ci-plan/rules.ts`), which a test
//! below holds these to.

/// One part: the CI job it stands in for, and the program with its arguments (`{tmp}` is a folder deleted after the run)
/// and settings.
pub(crate) struct Part {
    pub(crate) job: &'static str,
    pub(crate) program: &'static str,
    pub(crate) args: &'static [&'static str],
    pub(crate) env: &'static [(&'static str, &'static str)],
}

pub(crate) const PARTS: &[Part] = &[
    // The workspace's lint and tests.
    Part {
        job: "macos-check",
        program: ".github/ci/check.sh",
        args: &[],
        env: &[("CI_PLATFORM_ONLY", "true")],
    },
    // What a release's set has but the kernel (which takes Docker): the agent's initramfs, the VM helper and the daemon,
    // built, signed and held to their lines.
    Part {
        job: "macos-assets",
        program: "cargo",
        args: &[
            "xtask",
            "containers-assets",
            "--only",
            "agent,helper,daemon",
            "--out",
            "{tmp}/set",
        ],
        env: &[],
    },
];

/// ci.yml's `env:`, so that a warning fails a build here as it does there.
pub(crate) const CI_ENV: &[(&str, &str)] = &[
    ("RUSTFLAGS", "-D warnings"),
    ("CARGO_PROFILE_DEV_DEBUG", "0"),
    ("CARGO_PROFILE_TEST_DEBUG", "0"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> String {
        std::fs::read_to_string(format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The hook asks for the stamp by the planner's list, so a part the planner names must be one that runs here.
    #[test]
    fn the_parts_are_the_ones_the_planner_asks_for() {
        let planner = read("tools/ci-plan/rules.ts");
        let list = planner
            .split_once("export const MAC_CHECKS = [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .unwrap()
            .0;
        let mut asked: Vec<&str> = list
            .split(',')
            .map(|n| n.trim().trim_matches('"'))
            .collect();
        let mut run: Vec<&str> = PARTS.iter().map(|p| p.job).collect();
        asked.sort_unstable();
        run.sort_unstable();
        assert_eq!(asked, run);
    }

    /// A release's set is held to these lines on the owner's Mac, after the tag: a file over its line must be seen
    /// here before (the initramfs was not, until 2026-12-25). Only the kernel is left out.
    #[test]
    fn every_file_with_a_size_line_is_built_here_but_the_kernel() {
        let assets = PARTS.iter().find(|p| p.job == "macos-assets").unwrap();
        let at = assets.args.iter().position(|a| *a == "--only").unwrap();
        let built: Vec<&str> = assets.args[at + 1].split(',').collect();
        let limits = read("xtask/containers-asset-limits.txt");
        let files = limits
            .lines()
            .filter_map(|l| l.split('#').next()?.split_whitespace().next());
        for file in files {
            let part = match file {
                "Image" => continue,
                "initramfs.cpio" => "agent",
                "doze-vmm" => "helper",
                "doze-containerd" => "daemon",
                other => panic!("no part of the set is known for {other}"),
            };
            assert!(built.contains(&part), "{file} is not built");
        }
    }

    #[test]
    fn every_script_is_there_and_builds_with_cis_settings() {
        for part in PARTS.iter().filter(|p| p.program != "cargo") {
            let script = read(part.program);
            assert!(script.starts_with("#!"), "{}", part.program);
            let mac_only = part.env.contains(&("CI_PLATFORM_ONLY", "true"));
            assert_eq!(
                mac_only,
                script.contains("CI_PLATFORM_ONLY"),
                "{}",
                part.program
            );
        }
        let ci = read(".github/workflows/ci.yml");
        for (name, value) in CI_ENV {
            assert!(ci.contains(&format!("\n  {name}: {value}\n")), "{name}");
        }
    }
}
