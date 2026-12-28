# Releasing

A release is a tag, `engine/vX.Y.Z`, on a commit of `main`. The workflow
[`engine-release.yml`](../.github/workflows/engine-release.yml) builds the kernel and the Linux files, tries them, and
publishes everything on one GitHub release. The macOS files are built and signed on a maintainer's Mac, because GitHub
rarely has a Mac free. A version that is out is never changed; a mistake is fixed by a higher one.

## Steps

```sh
# 1. In a pull request: the version in crates/{doze-containers,doze-guest,dzc}/Cargo.toml, and what changed for users in
#    packaging/release/notes/X.Y.Z.md. Merge it. The workflow refuses a tag that differs from the tree, or has no notes.

# 2. Check main on a Mac. CI has no macOS job.
cargo xtask mac-check --all

# 3. Tag that commit. This starts the workflow.
git fetch origin
git tag engine/vX.Y.Z <commit>
git push origin engine/vX.Y.Z

# 4. On the Mac, build the macOS files from the tag, sign them and send them to the draft release. The kernel comes from
#    the workflow, so give it a few minutes if the kernel has changed.
git switch --detach engine/vX.Y.Z
just release-mac engine/vX.Y.Z --upload
```

**No check starts a virtual machine.** Before step 4's upload, run it with `--sign` in place of `--upload`, unpack the
tarball from `target/release-mac/`, and run a container with it in [a home of its own](development.md#run-what-you-build).
The upload then takes those same files.

The workflow stops at its job `mac-files` if it gets there before the upload, and nothing has been published then. Step
4 prints the command that continues it:

```sh
gh run rerun <run> --failed -R doze-dev/doze-containers
```

That works for 30 days. Later, start the workflow by hand:

```sh
gh workflow run engine-release --ref engine/vX.Y.Z -f version=X.Y.Z -f dry_run=false
```

Afterwards the workflow opens a pull request on `doze-dev/homebrew-tap` with the new formula. Without the secret
`HOMEBREW_TAP_TOKEN` it says that it did not; the formula is then on the release as `doze-containers.rb`. doze takes the
new engine when its own pin is moved, in its repository. The first engine signed with a Developer ID needs a change in doze
before that: doze's `mac-check` refuses an engine signed by another team than the app, and a local app is signed ad hoc.

## Trying it without publishing

```sh
gh workflow run engine-release --ref main -f version=X.Y.Z -f dry_run=true     # Linux
just release-mac --dry-run                                                     # macOS, signed ad hoc
```

The label `engine-release-dry-run` on a pull request does the first for that pull request. Put the label `ci` back after
it, not before: any other label makes the required check red. Every change to `packaging/` or to the workflow needs a dry
run, because CI runs none of it.

## The signing key

A Mac that builds releases needs Xcode, `gh auth login`, `rustup target add aarch64-unknown-linux-musl`, and a key made
once:

```sh
ssh-keygen -t ed25519 -f ~/.ssh/doze-release -C "doze release"
echo "owner-mac namespaces=\"doze-release-mac\" $(cut -d' ' -f1,2 ~/.ssh/doze-release.pub)" >> tools/release-mac/allowed-signers
```

Give it a passphrase: without one, any program running as you could sign a release, and the upload refuses a key that
has none. Then merge the new line in `allowed-signers`. The workflow reads that file from `main`, so a key counts only
once it is there, and taking the line out ends it at once. The same key serves doze, doze-cloud and doze-broker.

This signature is ours, over the list of files. The programs have one of their own:

## Signing with Apple

macOS stops a program that a browser downloaded, unless a Developer ID signed it and Apple has looked it over
("notarised" it). Our programs are signed ad hoc and not notarised until `recipe.ts` names a team. Once per Mac:

1. **The certificate.** At <https://developer.apple.com/account/resources/certificates/add> choose **Developer ID
   Application**, and give it a signing request made in Keychain Access on this Mac. An old request will do while its
   private key is still in this Mac's keychain. Download the certificate and double-click it. It is there when this lists
   it, with your team id in brackets:

   ```sh
   security find-identity -v -p codesigning
   ```

   The name in it, yours as Apple has it, goes into every program you sign, and anybody can read it there.

2. **The notary login.** Make an app-specific password at <https://account.apple.com>. This asks for it and keeps it in
   the keychain:

   ```sh
   xcrun notarytool store-credentials notary --apple-id <your Apple ID> --team-id <team id>
   ```

3. **Their names**, in `~/.zshrc`:

   ```sh
   export DOZE_RELEASE_IDENTITY=<team id>
   export DOZE_RELEASE_NOTARY_PROFILE=notary
   ```

4. **A try**, of any clean commit. It builds, signs and notarises, and uploads nothing:

   ```sh
   just release-mac --dry-run --sign
   ```

Then, in each repository, a pull request adds `team: "<team id>"` to the recipe in `tools/release-mac/recipe.ts`. From
the next tag on, `--upload` signs and notarises, and the workflow refuses files that are not. `bun test ./tools/release-mac`
names the pages that still tell users the programs are not notarised; change them in the same pull request, with the words
on this page and, here, the release's text in `engine-release.yml`.

What is different in a release after that:

- macOS asks before `codesign` may use the key, once for each program, when they have been built. Choose **Allow**.
  **Always Allow** would let any program running as you sign as you. If you miss it, the build waits and asks whether to
  try again.
- Then Apple is asked, which takes minutes as a rule. If you stop it there, the same command goes on from there.
- Before the upload Apple is asked once more about the very programs in the files. What it does not confirm stays here.
- If Apple refuses, its log is printed and nothing is uploaded.
- Files built without `--sign` are built again: an ad hoc file never stands in for a signed one.

This holds for doze-cloud and doze-broker too.

Use these names, not `DOZE_SIGN_ID`: that one, left in a shell, signs every local build. A tarball cannot carry Apple's
answer as an app does, so a Mac asks for it online the first time it runs a program.

## What is checked

**On the Mac**, `tools/release-mac` refuses to start unless the tree is clean and the commit is the tag's and on `main`.
It builds in a fresh clone in a temporary folder with none of your shell's variables, and signs the programs. Then it
checks the set against its manifest, starts the daemon and asks it things with `dzc`, and installs the formula into a
Homebrew of its own. It checks that no program needs a newer macOS than before, that no path from your home folder ended
up inside, and what each program's signature says: the team, a secure timestamp, the hardened runtime, its own identifier,
and no entitlement but `doze-vmm`'s. What it did goes into `mac-build.json` with each file's SHA-256, and that is what
you sign.

**On GitHub**, `smoke-linux` installs the deb, runs `hello-world` through the engine's socket with a normal `docker`,
reads it with `dzc`, and removes and purges it, on both architectures. The rpm is built from the same files and not
installed. `mac-files` checks the signature, the commit, the checks and every SHA-256, that the kernel is the one this
run built, and, once `recipe.ts` names a team, that this team signed the programs and Apple accepted them. Later jobs use
the very files it checked.

GitHub did not see the macOS build. The signature is a maintainer's word that the files came from the tag, and the run's
summary says so.

## What is in a release

| File | For |
|---|---|
| `doze-containers-<v>-darwin-arm64.tar.gz` | macOS |
| `doze-containers-<v>-linux-x86_64.tar.gz`, `…-linux-arm64.tar.gz` | Linux without a package |
| `doze-containers_<v>_amd64.deb`, `…_arm64.deb` | Debian, Ubuntu |
| `doze-containers-<v>-1.x86_64.rpm`, `….aarch64.rpm` | Fedora, RHEL |
| `doze-containers.rb` | the Homebrew formula |
| `SHA256SUMS`, `mac-build.json`, `mac-build.json.sig` | checking the rest |

doze's installer, its app and the packages rely on the names and on this layout, so change them here and there together:

- **macOS.** One folder, `doze-containers/`, with `bin/dzc` and `libexec/doze-containers/`: `doze-containerd`,
  `doze-vmm`, `Image`, `initramfs.cpio` and `manifest.json`. A command finds its engine at `../libexec/doze-containers`.
- **Linux.** One folder, `doze-containers/`, with `doze-containerd`, `doze-guest`, `dzc-test`, `manifest.json`,
  `VERSION`, `install.sh`, `uninstall.sh`, the two systemd units, and `bin/dzc`. The scripts stop the engine with
  `dzc-test`; it is never put on a `PATH`.

Never sign a program again without correcting the manifest, as `recipe.ts` does: the manifest has the programs' sizes,
and the daemon refuses to start with a file of another size. `dzc` is not in the manifest.

## Where an installer puts it

| | Homebrew, tarball | doze's app | deb, rpm | Linux tarball |
|---|---|---|---|---|
| The set | `libexec/doze-containers` under the prefix | in the app | `/usr/libexec/doze-containers` | `/usr/local/lib/doze-containers` |
| What runs | a copy in `~/.doze/containers/engine/<v>-<commit>` | the same copy | the package's files | the installed files |
| `dzc` | `bin/dzc` | not included | `/usr/bin/dzc` | `/usr/local/bin/dzc`, a link |
| Started by | a launchd job of the user's | the same job | `doze-containers.socket` | the same unit |

On a Mac the engine never runs from where it was installed, so replacing those files cannot break one that runs. The
front door that has the newer engine copies it, and keeps the copy before.

What the packages' scripts do:

- **Install:** make the group, enable and start the socket, not the service. They never add anybody to the group.
- **Upgrade:** stop an engine that runs no container. One that does goes on with the old programs until it is idle.
- **Remove:** stop the engine and take away its networks, firewall tables and cgroups. The data and the group stay.
- **Purge** (deb only): delete the data and the group.
