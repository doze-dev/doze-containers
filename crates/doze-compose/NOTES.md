# doze-compose: notes

What this crate was written from, what was checked against Compose itself, where it knowingly differs, and
what is still unchecked.

## Sources

The rules were first taken from the source of `compose-go` (the library `docker compose` loads files with),
`docker/go-connections` (short ports), `mattn/go-shellwords` (command splitting) and `docker/cli` `kvfile`
(the `raw` env file format). They were then checked against the real thing, as described next.

## The oracle

`tests/oracle/record.py` runs `docker compose config --format json` on every case in `tests/corpus/cases.json`
and saves what it says (or the error it gives) as `tests/corpus/*.expected.json`. `tests/oracle.rs` loads the
same cases with this crate and compares, field by field, through the two normalisers in `tests/neutral/`.
The Compose version is in `tests/corpus/ORACLE_VERSION.txt` (Docker Compose 5.4.0 when this was written).

- 361 cases: 78 with files in `tests/corpus` and 283 one-line probes (group `probes`, one golden file).
- About 2,500 fields compared; for a case Compose refuses, the comparison is that this crate refuses it too.
- Compared: project name, the set of services, image, build (context, dockerfile, inline, target, network, args,
  additional contexts, secrets), command, entrypoint, environment as resolved (with `env_file` and bare names),
  ports (address, published, target, protocol, mode, name, app protocol), volumes (type, source, target,
  read-only, bind and volume and tmpfs options), tmpfs, expose, devices, depends_on (condition, restart,
  required), healthcheck (test, the durations in nanoseconds, retries, disable), restart, deploy (replicas, mode,
  limits and reservations with devices, restart policy), profiles, networks with aliases and addresses,
  network_mode, labels, annotations, sysctls, ulimits, user, working_dir, stop_signal, stop_grace_period,
  extra_hosts, cap_add, cap_drop, dns and friends, security_opt, links, volumes_from, logging, secrets and
  configs references, the sizes (`mem_limit`, `shm_size`, ...), `cpus`, `scale`, the boolean flags, and for
  top-level networks, volumes, configs and secrets: name, external, internal, attachable, driver, driver
  options, labels, file, content, environment and ipam pools.
- Not compared, because `config` does not print them or prints them another way: warnings; top-level resources
  no service uses (`config` leaves them out); `env_file` entries (`config` folds them into `environment`); the
  `consistency` of a mount; `develop`; everything kept untyped in `Service::other`; line numbers and messages
  of errors (only that both sides refuse).

To record again after changing the corpus or upgrading Compose: `python3 tests/oracle/record.py`.

## Found by the oracle and fixed

1. A YAML number where text is wanted reads as Go prints it, as in Compose: `V: 1.10` is `1.1`, `0x10` is
   `16`, `0755` is `493`, `1e3` is `1000`, `1e6` is `1e+06`, `1_000` is `1000`, `TRUE` is `true`.
2. Strings are strict where Compose's schema says string: `user: 1000`, `command: [sleep, 10]`, `hostname: 5`,
   a bare-number duration and so on are errors. Numbers are still taken where the schema takes them
   (`environment` and `labels` values, `expose`, `ports`, sizes, `cpus`, options). Booleans as strings are
   `true/yes/y/on` and `false/no/n/off` in any case, and nothing else.
3. Command splitting: `\n` and `\t` after a backslash become a newline and a tab; a file descriptor number
   before `>` is dropped only when the word is all digits; a lone `)` is an error.
4. Interpolation follows Compose's brace handling exactly, quirks included: `${A:-{x}` is `{x`, `${A:-{}` is `{`.
5. `.env`: `\0NNN` octal escapes are translated.
6. `format: raw` env files are read like `docker run --env-file` (values as written; a name with whitespace
   is an error; a bare name comes from the environment).
7. A file with several YAML documents is those documents merged in order. A document that is not a mapping
   (a bare `---`) is an error, and so is a project with nothing in it ("empty compose file").
8. One entry per identity inside a single file too: two mounts on one target, the same port twice, repeated
   capabilities, DNS servers, profiles, exposed ports. A repeated `security_opt` or `volumes_from` is an error.
9. `!reset` on one key inside `environment`, `labels` and the other key-value sections removes that key.
10. A build argument without a value takes the project environment's value, or is left out.
11. Devices: `a:b` is always source and target, the third part is not checked, four parts are an error.
12. Dependency cycles are reported by `Project::select` (Compose reports them when it loads), and an optional
    dependency on a service that is off stays listed, as in `config`.
13. New checks Compose has: `container_name` with more than one replica, and its pattern; `scale` against
    `deploy.replicas`; `pull_policy` values; names of services and top-level resources; a device request without
    `capabilities`; a watch rule other than `rebuild` without `target`; an external volume with `driver`,
    `driver_opts` or `labels`; a secret with `content`; more than one of `file`, `environment`, `content`; an
    empty `image`; `.inf` and `.nan`.
14. Relaxed to match: an empty `healthcheck.test` list is accepted; `external: true` with `file` is accepted.

## Confirmed by the oracle (were "Not verified")

- YAML 1.1 words (`yes`, `on`, `off`) as environment values and labels stay strings; a leading-zero number is
  octal; `mode: 0440`, `"0440"`, `0o440` and `288` are the same mode.
- A bare number as a duration is refused.
- The line of a command stops at the first unquoted `;`, `&`, `|`, `<` or `>`.
- `.env`: quotes, `export`, inline comments, `KEY: value`, multi-line values, references to earlier lines and
  to the host, a bare key, and the two error cases (unterminated quote, bad character in a name).
- Environment precedence: `environment` over `env_file`, later files over earlier ones, interpolation of file
  values from the project environment and then from `environment`; and a bare name that is not set on the host
  removes the variable even when an `env_file` sets it.
- `!reset` and `!override`, in a single file and across files; a null in a later file keeps the earlier value.
- `extends`: the whole service is inherited (`depends_on`, `links`, `volumes_from`, `profiles`, `ports`
  included); `extends.file` is relative to the directory of the file it is written in, through two levels;
  the base's relative paths are relative to its own file; the circular and missing cases are errors.
- `include`: a resource defined on both sides is merged with the including file on top; identical definitions
  are fine; the included project's own `.env`, an `env_file` on the include, a nested include, and the rule
  that variables already set win.
- Project names: from `-p`, `COMPOSE_PROJECT_NAME`, `name:` (normalised silently) and the directory; an
  invalid explicit name and an unusable directory name are errors; `COMPOSE_PROJECT_NAME` is there for
  interpolation.
- Profiles: a required dependency on a service that is off is an error when the project is loaded; `*`.
- Long-syntax bind mounts: no `bind` section means no bind options; with one, `create_host_path` is true
  unless it says false. Targets are cleaned (`/x/../y/` is `/y`); an absolute source is kept as written.
- Build contexts: URLs are kept, `~` is expanded, relative paths are joined; `additional_contexts` likewise.
- The load-time checks: image or build, `network_mode` with `networks`, undefined networks, volumes, secrets,
  configs and services.
- Merging two files: every rule in the `merge_*` corpus files, and the uniqueness of volumes by target.

## Differences left (each is a case in `LEFT` in `tests/oracle.rs`)

- **Unknown keys** (`nv_unknown_key`, `p209`): a warning here, an error in Compose. Deliberate: a newer Compose
  file should still load, with the unknown key reported.
- **An unquoted date** (`nv_timestamp`): `BUILD_DATE: 2024-01-01` stays `2024-01-01` here; Compose prints
  `2024-01-01 00:00:00 +0000 UTC`. Left because the Compose result is an accident of its YAML decoding.
- **Merging `ipam.config`** (`nv_ipam_merge`): Compose 5.4 loses pools (two pools become one wrong one). Here
  pools merge by subnet and the others are kept. Left because the Compose result cannot be what is meant.
- **A fractional or exponent `mem_limit`** (`p034`, `p035`): Compose accepts `mem_limit: 1.5` and drops it
  without a word. Here it is an error.
- **A negative duration** (`p049`): accepted by Compose, an error here; the model's durations are unsigned.
- **`published` in the long port form** (`p109`): Compose takes any string; here it must be a port or a range.
- **`oom_score_adj` out of range** (`p179`): refused by Compose's schema; kept untyped here, so not checked.
  The same holds for every key in `Service::other`.
- **A long-form port with a numeric `published` next to the same port in short form** (`p247`): Compose keeps
  both (its key for the long form is malformed when `published` is a number); here they are one port.

## Not done

- **Image names are not validated.** `image` is kept as written; `doze_oci::Reference` is not used, so that this
  crate depends on nothing in the workspace. `docker compose config` does not validate them either
  (`"bad image name!!"` passes there); the caller parses the name when it pulls.
- **No JSON-schema validation as such.** The checks listed above were added one by one from what the oracle
  showed. A key or a shape nobody probed may be accepted here and refused by Compose.
- **`configs`/`secrets` with `environment`** keep the variable's name; the value is not read into the model.
- **Remote `include` and `extends`** (Git, OCI) are not supported: every path is a file path given to `Files`.
- **Keys kept as untyped JSON, unchecked**: those listed as `KEPT` in `src/parse/service.rs`
  (`label_file`, `post_start`, `pre_stop`, `provider`, `models`, `gpus`, `blkio_config`, ...), in
  `src/parse/deploy.rs` (`update_config`, `rollback_config`, `placement`, `endpoint_mode`) and in
  `src/parse/build.rs` (`ulimits`, `privileged`, `entitlements`, `sbom`, `provenance`, `isolation`).
- **Top-level `models` and `jobs`** are not known: they give an unknown-key warning.
- **`COMPOSE_PROFILES`, `COMPOSE_FILE`, `COMPOSE_PATH_SEPARATOR`** are for the caller.
- **Windows paths** are recognised (drive letters, UNC) and left alone, but relative paths are only joined
  with `/`. Nothing about Windows was run through the oracle.
- **Start order** is a list, not the layers that could start in parallel.

## Not verified

1. **Warnings.** Compose's own warnings (unset variable, obsolete `version`) were not compared with ours.
2. **Error messages and positions.** The oracle checks that both sides refuse a case, not that they refuse it
   for the same reason. In a case with two problems the two sides may be looking at different ones.
3. **`Project::select` with targets** (`docker compose up web`): `config` takes no targets, so the rule that a
   named service turns its own profiles on, and the pruning to its dependencies, were not compared.
4. **`container_environment` as the engine sees it.** It was compared with what `config` prints, not with the
   environment of a container that was started.
5. **Other Compose versions.** Everything above is Docker Compose 5.4.0. The brace quirk, the shellwords
   version and the ipam merge are the kind of thing that changes between versions.
6. **Merge rules outside the corpus**: `ulimits`, `networks.*.labels`, `deploy.labels`, `build.extra_hosts`
   and merges of long-form port and volume entries are implemented from the source and not in any case.
7. **Uniqueness of secrets, configs, devices and env files** by target or path is implemented from the source;
   the probes cover devices and plain lists, not secrets and configs with clashing targets.
8. **Interpolation**: only the first error in a file is reported here; Compose reports all of them.
9. **`yaml-rust2`** is trusted not to panic on any text; the property tests (20,000 cases each, run by hand;
   256 by default) found nothing, which is evidence and not proof. It is also a different YAML reader from
   Compose's, so unusual YAML (tags, complex keys, odd block scalars) may read differently.
