#!/bin/sh
# The hooks' test: pre-push against real pushes, in temporary repositories. Run by an xtask test
# (`cargo test -p xtask hooks`), or by hand: sh .githooks/test.sh
# To look for a failure that depends on timing, run it many times, in several terminals at once:
#   i=0; while [ $i -lt 2000 ] && sh .githooks/test.sh > /dev/null; do i=$((i+1)); done; echo "$i runs passed"
set -eu
hooks=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM
# Nothing of the caller's git: not its configuration, and not the repository of a hook this may run under.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
unset DOZE_SKIP_GATES DOZE_SKIP_MAC

fail() { echo "FAIL: $1" >&2; [ ! -f "$work/out" ] || cat "$work/out" >&2; exit 1; }
# passes NAME COMMAND...: the command succeeds. refuses NAME COMMAND...: it fails, and says to run the gates.
passes() { name=$1; shift; "$@" >"$work/out" 2>&1 || fail "$name: refused"; echo "ok   $name"; }
refuses() {
  name=$1; shift
  if "$@" >"$work/out" 2>&1; then fail "$name: let through"; fi
  grep -q "run cargo xtask gates" "$work/out" || fail "$name: refused without saying what to run"
  [ "$(grep -c "pre-push:" "$work/out")" = 1 ] || fail "$name: more than one line"
  echo "ok   $name"
}
# What a passing `cargo xtask gates` does (xtask/src/stamp.rs): the working directory's tree, from a temporary index
# that is a copy of the real one. The copy keeps the index's time (cp -p): git reads again any file as new as its
# index, and a copy with a new time would have it trust what the index says of a file edited since.
# `stamp_in FILE WORD...` writes the stamp to <git-dir>/FILE: doze-gates-ok for the gates, doze-mac-ok for `cargo xtask
# mac-check`, with the words for what it ran after the tree. Here there is no planner, so the hook cannot tell what a change needs and asks for the macOS stamp too:
# `gates_pass` is both passing, and the macOS cases at the end stamp one at a time.
stamp_in() {
  dir=$(git rev-parse --absolute-git-dir)
  cp -p "$dir/index" "$dir/test-index.$$" 2>/dev/null || rm -f "$dir/test-index.$$"
  tree=$(GIT_INDEX_FILE="$dir/test-index.$$" git add -A && GIT_INDEX_FILE="$dir/test-index.$$" git write-tree)
  rm -f "$dir/test-index.$$"
  file=$1; shift
  echo "$tree${*:+ $*}" >> "$dir/$file"
}
gates_pass() { stamp_in doze-gates-ok; stamp_in doze-mac-ok all; }
change() { echo "$1" >> file.txt; }
# --no-verify: pre-commit (the format check) has nothing to check here; pre-push is not a commit hook and still runs.
commit() { git add -A && git commit -q --no-verify -m "$1"; }

git init -q --bare "$work/remote.git"
git init -q -b main "$work/repo"
cd "$work/repo"
git config core.hooksPath "$hooks"
git remote add origin "$work/remote.git"

change one; commit first
refuses "a commit the gates never saw" git push -q origin main
gates_pass
passes "a commit whose tree passed the gates" git push -q origin main

change two
gates_pass
commit second
passes "gates first, then the commit of what they checked" git push -q origin main

change three; commit third
refuses "a commit made after the last pass" git push -q origin main
# Both bypasses: without a planner the macOS check is asked for too (a real docs-only push has none to ask for).
DOZE_SKIP_GATES=1 DOZE_SKIP_MAC=1 git push -q origin main >"$work/out" 2>&1 || fail "the bypass: refused"
grep -q "pre-push: bypassed" "$work/out" || fail "the bypass: did not say it was bypassed"
echo "ok   DOZE_SKIP_GATES=1 pushes and says so"

git checkout -q -b side
change four; commit fourth
gates_pass
git checkout -q main
change five; commit fifth
gates_pass
passes "two branches, each checked, in one push" git push -q origin main side

change six; commit sixth
refuses "one unchecked branch among two" git push -q origin main side
passes "deleting a branch" git push -q origin :side
git tag v1
passes "a tag, even of an unchecked commit" git push -q origin v1

git worktree add -q -b linked "$work/linked" HEAD
cd "$work/linked"
change seven; commit seventh
refuses "a linked worktree has its own stamps" git push -q origin linked
gates_pass
[ -f "$work/repo/.git/worktrees/linked/doze-gates-ok" ] || fail "the linked worktree's stamp is not in its own git directory"
passes "a linked worktree, checked" git push -q origin linked

# The comparison is of whole lines: a line that merely contains the hash is not a stamp.
cd "$work/repo"
echo "not-a-tree$(git rev-parse 'HEAD^{tree}')" > .git/doze-gates-ok
refuses "a stamp that only contains the tree's hash" git push -q origin main

# An edit that keeps the file's size. The file, the index that records it and the edit are given one time, as when all
# three happen within a second; the gates pass later. Git's own index sees the edit (the file is as new as the index,
# so it is read); a copy of the index with a new time does not, the tree stamped is the one before the edit, and the
# push of the commit is refused. The change time cannot be set, so this repository does not compare it.
git config core.trustctime false
echo three > same.txt; commit eighth
touch -t 200101010000 same.txt
git update-index -q --refresh
touch -t 200101010000 .git/index
echo seven > same.txt
touch -t 200101010000 same.txt
gates_pass
commit ninth
passes "an edit that keeps the size, in the second the index was written" git push -q origin main

# The macOS check. Without a planner the hook asks for the stamp of `cargo xtask mac-check`.
mac_refuses() {
  name=$1; shift
  if "$@" >"$work/out" 2>&1; then fail "$name: let through"; fi
  grep -q "run cargo xtask mac-check" "$work/out" || fail "$name: refused without saying what to run"
  grep -q "DOZE_SKIP_MAC=1" "$work/out" || fail "$name: refused without naming the bypass"
  echo "ok   $name"
}
change mac; commit mac
stamp_in doze-gates-ok
mac_refuses "the gates passed, the macOS check did not run" git push -q origin main
DOZE_SKIP_MAC=1 git push -q origin main >"$work/out" 2>&1 || fail "the macOS bypass: refused"
grep -q "DOZE_SKIP_MAC=1" "$work/out" || fail "the macOS bypass: did not say it was bypassed"
echo "ok   DOZE_SKIP_MAC=1 pushes and says so"
change mac2; commit mac2
stamp_in doze-gates-ok
stamp_in doze-mac-ok
stamp_in doze-mac-ok macos-check macos-assets
mac_refuses "no planner, and a stamp that is not an --all run's" git push -q origin main
grep -q "mac-check --all" "$work/out" || fail "no planner: the refusal does not ask for --all"
stamp_in doze-mac-ok all
passes "the gates passed, the macOS check too" git push -q origin main

# With a planner: a stand-in for tools/ci-plan/plan.ts that answers `--mac-checks` as the file needs-mac says.
if command -v bun > /dev/null 2>&1; then
  mkdir -p tools/ci-plan
  printf '%s\n' 'if (!process.argv.includes("--mac-checks")) process.exit(2);' \
    'console.log(JSON.stringify({ type: "message", message: "a version manager, first" }));' \
    'if (require("node:fs").existsSync("needs-mac")) console.log("macos-check\nmacos-assets");' > tools/ci-plan/plan.ts
  commit planner
  stamp_in doze-gates-ok
  passes "the planner says no part of mac-check is reached" git push -q origin main
  : > needs-mac; commit needs-mac
  stamp_in doze-gates-ok
  mac_refuses "the planner names parts of mac-check" git push -q origin main
  grep -q "(macos-check macos-assets)" "$work/out" || fail "the planner names parts of mac-check: the refusal does not name them"
  # says WORD...: the Mac's one stamp is of this tree, with these words. (Runs that add up are xtask's to write and test.)
  says() { echo "$(git rev-parse 'HEAD^{tree}')${*:+ $*}" > .git/doze-mac-ok; }
  says
  mac_refuses "a stamp from before stamps said what was run" git push -q origin main
  says macos-check
  mac_refuses "a stamp of some of what the planner names" git push -q origin main
  grep -q "(macos-assets)" "$work/out" || fail "a partial stamp: the refusal does not name only what is left"
  echo "$(git rev-parse 'HEAD^^{tree}') all" > .git/doze-mac-ok
  mac_refuses "a stamp of another tree" git push -q origin main
  says macos-assets macos-check
  passes "a stamp of all the planner names" git push -q origin main
  : > another; commit another
  stamp_in doze-gates-ok
  says all
  passes "a stamp of an --all run" git push -q origin main
fi
echo "hooks: all passed"
