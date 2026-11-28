#!/usr/bin/env python3
"""Records what the real `docker compose config` says for every case in tests/corpus/cases.json.

For each case the files are written into a fresh temporary directory (the project at <tmp>/proj, the home
directory at <tmp>/home/dev), `docker compose ... config --format json` is run with only the case's
environment, and the result is saved as tests/corpus/<name>.expected.json with the temporary prefix removed, so
that paths read /proj/... and /home/dev/... on every machine. A case Compose refuses is saved with its message.

Usage: python3 tests/oracle/record.py [case-name ...]      (standard library only; needs docker compose)
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.join(os.path.dirname(HERE), "corpus")


def compose_command():
    """The compose binary: the standalone one if there is one (it does not need the docker CLI's config)."""
    standalone = shutil.which("docker-compose")
    if standalone:
        return [standalone]
    return [shutil.which("docker") or "docker", "compose"]


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(text)


def corpus_text(name):
    with open(os.path.join(CORPUS, name), encoding="utf-8", newline="") as f:
        return f.read()


def record(case, compose):
    tmp = os.path.realpath(tempfile.mkdtemp(prefix="doze-compose-oracle-"))
    try:
        project = tmp + case.get("dir", "/proj")
        os.makedirs(project, exist_ok=True)
        os.makedirs(tmp + "/home/dev", exist_ok=True)
        args = list(compose)
        texts = [case["text"]] if "text" in case else [corpus_text(name) for name in case["files"]]
        for i, text in enumerate(texts):
            label = "compose.yaml" if i == 0 else "compose.%d.yaml" % i
            write(os.path.join(project, label), text)
            args += ["-f", os.path.join(project, label)]
        for rel, text in case.get("extra", {}).items():
            write(os.path.join(project, rel), corpus_text(text[1:]) if text.startswith("@") else text)
        args += ["--project-directory", project]
        for profile in case.get("profiles", []):
            args += ["--profile", profile]
        if "project_name" in case:
            args += ["-p", case["project_name"]]
        args += ["config", "--format", "json"]
        env = {"PATH": "/usr/bin:/bin", "HOME": tmp + "/home/dev"}
        env.update(case.get("env", {}))
        done = subprocess.run(args, env=env, cwd=project, capture_output=True, text=True, timeout=60)
        clean = lambda s: s.replace(tmp, "")
        if done.returncode == 0:
            return {"ok": True, "config": json.loads(clean(done.stdout))}
        lines = [l for l in clean(done.stderr).splitlines() if "level=warning" not in l]
        return {"ok": False, "error": "\n".join(lines).strip()}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def save(name, result):
    with open(os.path.join(CORPUS, name + ".expected.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, indent=1, sort_keys=True, ensure_ascii=False)
        f.write("\n")


def main():
    compose = compose_command()
    version = subprocess.run(compose + ["version"], capture_output=True, text=True, check=True).stdout.strip()
    with open(os.path.join(CORPUS, "cases.json"), encoding="utf-8") as f:
        cases = json.load(f)
    wanted = set(sys.argv[1:])
    groups = {}
    for case in cases:
        if wanted and case["name"] not in wanted and case.get("group") not in wanted:
            continue
        result = record(case, compose)
        print("%-32s %s" % (case["name"], "ok" if result["ok"] else "ERROR " + result["error"][:90]))
        if "group" in case:
            # Small cases written inline in cases.json share one golden file, keyed by case name.
            groups.setdefault(case["group"], {})[case["name"]] = result
        else:
            save(case["name"], result)
    for group, results in groups.items():
        save(group, results)
    if not wanted:
        write(os.path.join(CORPUS, "ORACLE_VERSION.txt"),
              "The *.expected.json files in this directory were recorded by tests/oracle/record.py with:\n%s\n" % version)


if __name__ == "__main__":
    main()
