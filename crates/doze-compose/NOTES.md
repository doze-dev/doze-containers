# doze-compose: notes

What this crate was written from, what was checked against Compose itself, where it knowingly differs, and
what is still unchecked.

## Sources

The rules were first taken from the source of `compose-go` (the library `docker compose` loads files with),
`docker/go-connections` (short ports), `mattn/go-shellwords` (command splitting) and `docker/cli` `kvfile`
(the `raw` env file format). They were then checked against the real thing, as described next.

## The oracle

`tests/oracle/record.py` runs the real `docker compose` on every case in `tests/corpus/cases.json` and saves
what it says as `tests/corpus/*.expected.json`. `tests/oracle.rs` loads the same cases with this crate and
compares, through the normalisers in `tests/neutral/`. The test reads only the golden files: it needs no
docker. The versions are in `tests/corpus/ORACLE_VERSION.txt` (Docker Compose 5.4.0, Docker Engine 29.5.2,
image `alpine:3.20` when this was written).

- **1,032 cases**: 81 with files in `tests/corpus` and 951 one-line probes (group `probes`, one golden file).
  Compose accepts 434 of them and refuses 598; this crate refuses 594 of those (the other 4 are the
  unknown-key cases below) and 1 that `config` accepts.
- **4,819 fields compared**, of four sorts:
  1. `docker compose config --format json`, field by field (the list is below).
  2. For the 594 cases both sides refuse: the **reason**. Compose's message and this crate's `Error` are each
     put into one of ten kinds (not YAML, wrong type, wrong value, unknown key, interpolation, undefined
     reference, cycle, file, project name, empty) and, when Compose's message names a path, the paths must name
     the same place (`tests/neutral/reasons.rs`).
  3. For the cases both accept: the **set of things warned about** (unset variables, the obsolete `version`,
     boolean words such as `yes`, the deprecated `external: {name}`), not the wording.
  4. For 22 cases, what a **container really got** on a Docker engine: the environment a started container
     prints (22 services, against `container_environment`), and the entry point and command the engine was
     given (13 services, from `docker inspect`, and from `/proc/1/cmdline` of a running container).
- Compared from `config`: project name, the set of services, image, build (context, dockerfile, inline, target,
  network, args, additional contexts, secrets), command, entrypoint, environment as resolved (with `env_file`
  and bare names), ports (address, published, target, protocol, mode, name, app protocol), volumes (type,
  source, target, read-only, bind and volume and tmpfs options), tmpfs, expose, devices, depends_on (condition,
  restart, required), healthcheck (test, the durations in nanoseconds and as printed, retries, disable),
  restart, deploy (replicas, mode, limits and reservations with devices, restart policy), profiles, networks
  with aliases and addresses, network_mode, labels (with `label_file`), annotations, sysctls, ulimits, user,
  working_dir, stop_signal, stop_grace_period, extra_hosts, cap_add, cap_drop, dns and friends, security_opt,
  links, volumes_from, logging, secrets and configs references, the sizes (`mem_limit`, `shm_size`, ...),
  `cpus`, `scale`, `oom_score_adj`, the boolean flags, and for top-level networks, volumes, configs and
  secrets: name, external, internal, attachable, driver, driver options, labels, file, content, environment
  and ipam pools.
- Not compared, because `config` does not print them or prints them another way: top-level resources no
  service uses (`config` leaves them out); `env_file` entries (`config` folds them into `environment`); the
  `consistency` of a mount; `develop`; the content of what is kept untyped in `Service::other`.

To record again after changing the corpus or upgrading Compose: `python3 tests/oracle/record.py` (add
`--no-engine` to keep the engine results as they are; the engine runs use projects named `doze-compose-<case>`
with no network and no mounts, and remove them).

## Found by the oracle and fixed

First round (against `config` only):

1. A YAML number where text is wanted reads as Go prints it: `V: 1.10` is `1.1`, `0x10` is `16`, `0755` is
   `493`, `1e3` is `1000`, `1e6` is `1e+06`, `1_000` is `1000`, `TRUE` is `true`.
2. Strings are strict where Compose's schema says string (`user: 1000` is an error); numbers are taken where
   the schema takes them. Booleans as strings are `true/yes/y/on` and `false/no/n/off`, in any case.
3. Command splitting: `\n` and `\t` after a backslash; a number before `>` is dropped; a lone `)` is an error.
4. Interpolation follows Compose's brace handling exactly: `${A:-{x}` is `{x`, `${A:-{}` is `{`.
5. `.env`: `\0NNN` octal escapes. `format: raw` env files are read like `docker run --env-file`.
6. Several YAML documents in a file are merged in order; a document that is not a mapping and an empty
   project are errors.
7. One entry per identity inside a single file (mounts by target, ports, capabilities, DNS, profiles, ...).
8. `!reset` on one key inside a key-value section; build arguments without a value; devices `a:b`.
9. Dependency cycles are reported by `Project::select`; an optional dependency on a service that is off stays.
10. Checks Compose has: `container_name` with replicas and its pattern, `scale` against `deploy.replicas`,
    `pull_policy`, names, device requests, watch rules, external volumes, secrets and configs sources, `.inf`.

Second round (owner's decision of 2026-11-28: fix everything a file Compose runs depends on):

11. **Dates and times without quotes** are what Compose gives the container: `BUILD_DATE: 2024-01-01` is
    `2024-01-01 00:00:00 +0000 UTC`. The forms that count are `Y-M-D`, `Y-M-DTh:m:s[.f]` with `Z` or `±hh:mm`,
    and `Y-M-D h:m:s[.f]`; anything else, a date that does not exist, and the same text in quotes stay text
    (39 shapes in `nv_timestamps`, all the same in a running container). Such a value is refused where
    Compose refuses it: as a key, in a list, where a string is required.
12. **A size written as a fraction or with an exponent** (`mem_limit: 1.5`, `shm_size: 1e3`) is accepted and
    dropped, as Compose does, with a `DroppedValue` warning. Which places take what: `mem_limit`,
    `memswap_limit` and `shm_size` take any number; `mem_reservation`, `build.shm_size` and `tmpfs.size` take
    whole numbers (a fraction is an error, `2.0` is dropped); `deploy.resources.*.memory` takes strings only.
    In a string, what is left of a byte is cut off (`"1.5"` is 1). A size of zero means "not set" to Compose.
13. **Negative durations** are accepted and carried: the model's type is now `Period` (signed nanoseconds), and
    it prints as Go does (`-1h30m0s`, `500µs`), which is compared with what Compose prints.
14. **`published` in the long port form** is any text or whole number, as Compose takes it; `published_range`
    holds the port or range when it reads as one. A target written `80.0` or `"80"` is 80.
15. **`oom_score_adj`** is typed and its range checked. **`label_file`** is typed, and its files are read into
    `labels` (under the labels of the Compose file, later files over earlier ones). The other untyped service
    keys are now checked for the shape Compose asks for, from 12 probes each (`src/parse/kept.rs`):
    `attach`, `oom_kill_disable` (boolean or boolean word), `use_api_socket` (boolean), `cgroup` (`host` or
    `private`), `cgroup_parent`, `cpuset`, `isolation`, `mac_address`, `runtime`, `userns_mode`, `uts`
    (string), `cpu_count` (whole number, not negative), `cpu_percent` (0 to 100), `cpu_period`, `cpu_quota`,
    `cpu_rt_period`, `cpu_rt_runtime`, `cpu_shares`, `pids_limit` (number or numeric string),
    `mem_swappiness` (whole number), `blkio_config` (mapping with its six keys; `weight` a number),
    `credential_spec` (mapping with `config`, `file`, `registry`), `storage_opt` (mapping),
    `device_cgroup_rules`, `external_links` (list of strings), `group_add` (list of strings or numbers),
    `post_start`, `pre_stop` (list of mappings with a `command`), `gpus` (`all` or a list of mappings),
    `provider` (mapping with a `type`; such a service joins no network), `models` (list of names or a
    mapping; each must be a top-level model).
16. **A long-form port beside its short-form twin**: both are kept when the long form writes `published` as a
    number, as Compose does; they are one port when it writes it as a string.
17. **Keys that are not strings** (`1.10: x`, `true: x`, `~: x`, a date) are errors, as in Compose.
18. **Reasons**: errors now say "wrong value" (not "wrong type") when a string of the right type cannot be
    read (`cpus: fast`, `condition: ready`), and loops in `extends` and `include` are `ErrorKind::Cycle`.
19. **Warnings Compose gives and this crate did not**: an unset variable in the project `.env`
    (`project_environment_reporting`) and in a label file; `yes`, `on`, `off` and the like where a boolean
    is wanted (`LegacyBoolean`); `external: {name: x}` (`Deprecated`).
20. **Engine**: an empty `command` does not clear the image's command (the engine is given none, so the
    image's runs); the model's documentation said otherwise.

## Differences left (each is a case in `LEFT` in `tests/oracle.rs`)

- **Unknown keys** (`nv_unknown_key`, `p209`, and inside `blkio_config` and `credential_spec`: `p512`, `p643`):
  a warning here, an error in Compose. This is the owner's decision of 2026-11-28: a newer Compose file must
  still load, with the unknown key reported.
- **Merging `ipam.config`** (`nv_ipam_merge`): Compose 5.4 loses pools (two pools become one wrong one). Here
  pools merge by subnet and the others are kept. Also the owner's decision: the Compose result is a bug.
- **A container port above 65535** (`p472`, `target: 70000`): `config` prints it, `docker compose up` refuses
  it ("invalid port '70000': value out of range", tried on the engine). Here it is refused when loaded.

## Refused by both for reasons that read differently (`REASONS_LEFT` in `tests/oracle.rs`, 11 of 594)

- `p095`, `p132`, `p541`: Compose's schema reports a missing key or a negative number as a wrong type ("must
  be a string"); here it is named for what it is.
- `p940`: `blkio_config: {weight: abc}`: a wrong type to Compose, a wrong value here.
- `p164`, `p165`: `container_name` with more than one replica: the same conflict, but Compose names a path
  that is not a place in the file (`services.scale`).
- `p183`, `p200`, `p211`, `p823`: Compose's schema reports a secret with `content`, a name with bad
  characters, and a provider without `type` as unknown keys.
- `p241`: `.inf` is refused here when the YAML is read, by Compose when it validates.

For `oom_score_adj` and `cpu_percent` Compose's message is "must be a string" for a wrong type and for a
number out of range alike; either reason is taken as agreement there. A path counts as the same place when one
side names a parent of the other (`ports` for `ports[0]`) or leaves the front off (`healthcheck.test`).

## Not done

- **Image names are not validated.** `image` is kept as written; `doze_oci::Reference` is not used, so that this
  crate depends on nothing in the workspace. `docker compose config` does not validate them either.
- **No JSON-schema validation as such.** The checks were added one by one from what the oracle showed. A key
  or a shape nobody probed may be accepted here and refused by Compose.
- **Inside the untyped keys**: the fields of a hook, of a GPU request, of `blkio_config` devices, of `provider`
  options and of a model are kept and not checked. The untyped keys of `deploy` (`update_config`,
  `rollback_config`, `placement`, `endpoint_mode`) and of `build` (`ulimits`, `privileged`, `entitlements`,
  `sbom`, `provenance`, `isolation`) are kept without any check; nobody probed them.
- **`configs`/`secrets` with `environment`** keep the variable's name; the value is not read into the model.
- **Remote `include` and `extends`** (Git, OCI) are not supported: every path is a file path given to `Files`.
- **Top-level `models`** is kept as written (only its keys are used); **`jobs`** is not known.
- **`COMPOSE_PROFILES`, `COMPOSE_FILE`, `COMPOSE_PATH_SEPARATOR`** are for the caller.
- **Windows paths** are recognised (drive letters, UNC) and left alone, but relative paths are only joined
  with `/`. Nothing about Windows was run through the oracle.
- **Start order** is a list, not the layers that could start in parallel.

## Not verified

1. **The local time zone in dates.** The oracle runs Compose with `TZ=UTC`. A timestamp with an offset is
   printed as `+0530 +0530` there and here. On a machine whose own zone has that offset, Go prints the zone's
   name instead (`+0530 IST`), so Compose's result depends on the machine; this crate's does not.
2. **`Project::select` with targets** (`docker compose up web`): `config` takes no targets, so the rule that a
   named service turns its own profiles on, and the pruning to its dependencies, were not compared.
3. **On the engine**, only the environment, the entry point and the command were looked at, for the 22 cases
   that are about them, with the image replaced by `alpine` and ports, mounts, networks and dependencies taken
   out. Nothing else a container gets (mounts, ports, limits, labels, health checks) was compared on an engine.
4. **Other versions.** Everything above is Docker Compose 5.4.0 and Docker Engine 29.5.2. The brace quirk,
   the shellwords version, the ipam merge and the dropped sizes are the kind of thing that changes.
5. **Warnings**: the comparison is of what is warned about when both sides accept a file. Warnings Compose
   prints before refusing a file are not compared. This crate's own warnings with no counterpart in Compose
   (unknown keys, ignored volume options, dropped sizes) are not part of the comparison.
6. **Merge rules outside the corpus**: `ulimits`, `networks.*.labels`, `deploy.labels`, `build.extra_hosts`
   and merges of long-form port and volume entries are implemented from the source and not in any case.
7. **Unset variables inside `env_file` files** are not warned about here; whether Compose warns was not probed.
8. **Interpolation**: only the first error in a file is reported here; Compose reports all of them.
9. **`yaml-rust2`** is trusted not to panic on any text; the property tests (20,000 cases each, run by hand;
   256 by default) found nothing, which is evidence and not proof. It is also a different YAML reader from
   Compose's, so unusual YAML (tags, complex keys, odd block scalars) may read differently.
