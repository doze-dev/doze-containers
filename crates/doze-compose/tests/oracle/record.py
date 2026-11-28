#!/usr/bin/env python3
"""Records what the real `docker compose` says for every case in tests/corpus/cases.json.

For each case the files are written into a fresh temporary directory (the project at <tmp>/proj, the home
directory at <tmp>/home/dev) and `docker compose ... config --format json` is run with only the case's
environment (plus TZ=UTC, so that dates print the same everywhere). The result is saved as
tests/corpus/<name>.expected.json with the temporary prefix removed, so that paths read /proj/... and
/home/dev/... on every machine. A case Compose refuses is saved with its message; its warnings are saved too.

A case with an "engine" entry is also run on the Docker engine, to see what a container really gets:
  "env": [service, ...]  starts the service with `env` as its program and records the environment it prints;
  "cmd": [service, ...]  creates the container and records the entry point and command the engine was given,
                         and for a service without an entry point also /proc/1/cmdline of a running container.
Everything created there is in a project named doze-compose-<case> and is removed again.

Usage: python3 tests/oracle/record.py [case-or-group ...]     (standard library only)
       --no-engine skips the engine runs and keeps what the golden files already say about them.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
CORPUS = os.path.join(os.path.dirname(HERE), "corpus")
IMAGE = "alpine:3.20"
# What the engine and the image add to every container's environment.
ENGINE_ADDS = ("PATH", "HOSTNAME", "HOME")

# Keys of a service that would make a test container touch the machine (ports, mounts, other services).
ISOLATE = """      image: %s
      build: !reset null
      pull_policy: !reset null
      ports: !reset []
      volumes: !reset []
      volumes_from: !reset []
      depends_on: !reset null
      links: !reset []
      healthcheck: !reset null
      container_name: !reset null
      deploy: !reset null
      scale: !reset null
      networks: !reset null
      network_mode: none
      restart: "no"
      secrets: !reset []
      configs: !reset []
""" % IMAGE


def compose_command():
    """The compose binary: the standalone one if there is one (it does not need the docker CLI's config)."""
    standalone = shutil.which("docker-compose")
    if standalone:
        return [standalone]
    return [shutil.which("docker") or "docker", "compose"]


def docker_host():
    """Where the engine listens, taken from the current docker context (HOME is replaced when Compose runs)."""
    if os.environ.get("DOCKER_HOST"):
        return os.environ["DOCKER_HOST"]
    done = subprocess.run(["docker", "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"],
                          capture_output=True, text=True)
    return done.stdout.strip()


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(text)


def corpus_text(name):
    with open(os.path.join(CORPUS, name), encoding="utf-8", newline="") as f:
        return f.read()


def warnings_of(stderr):
    """The messages of Compose's warnings, without the time stamps."""
    found = []
    for line in stderr.splitlines():
        m = re.search(r'level=warning msg="((?:[^"\\]|\\.)*)"', line)
        if m:
            found.append(m.group(1).replace('\\"', '"'))
    return found


class Project:
    """One case laid out on disk, and the way to run Compose on it."""

    def __init__(self, case, compose, tmp):
        self.case, self.compose, self.tmp = case, compose, tmp
        self.dir = tmp + case.get("dir", "/proj")
        os.makedirs(self.dir, exist_ok=True)
        os.makedirs(tmp + "/home/dev", exist_ok=True)
        self.files = []
        texts = [case["text"]] if "text" in case else [corpus_text(name) for name in case["files"]]
        for i, text in enumerate(texts):
            label = "compose.yaml" if i == 0 else "compose.%d.yaml" % i
            write(os.path.join(self.dir, label), text)
            self.files.append(os.path.join(self.dir, label))
        for rel, text in case.get("extra", {}).items():
            write(os.path.join(self.dir, rel), corpus_text(text[1:]) if text.startswith("@") else text)
        self.env = {"PATH": "/usr/bin:/bin", "HOME": tmp + "/home/dev", "TZ": "UTC"}
        self.env.update(case.get("env", {}))

    def run(self, extra_files, command, name=None, host=None, timeout=120):
        args = list(self.compose)
        for path in self.files + extra_files:
            args += ["-f", path]
        args += ["--project-directory", self.dir]
        for profile in self.case.get("profiles", []):
            args += ["--profile", profile]
        if name or "project_name" in self.case:
            args += ["-p", name or self.case["project_name"]]
        env = dict(self.env)
        if host:
            env["DOCKER_HOST"] = host
        return subprocess.run(args + command, env=env, cwd=self.dir, capture_output=True, timeout=timeout)

    def clean(self, text):
        return text.replace(self.tmp, "")


def record_config(project):
    done = project.run([], ["config", "--format", "json"])
    stdout, stderr = done.stdout.decode(), project.clean(done.stderr.decode())
    if done.returncode == 0:
        result = {"ok": True, "config": json.loads(project.clean(stdout))}
    else:
        lines = [l for l in stderr.splitlines() if "level=warning" not in l]
        result = {"ok": False, "error": "\n".join(lines).strip()}
    result["warnings"] = warnings_of(stderr)
    return result


def container_output(project, override, service, name, host):
    """What the (stopped) container of `service` wrote to its standard output."""
    ident = project.run([override], ["ps", "-a", "-q", service], name, host).stdout.decode().split()[0]
    return subprocess.run(["docker", "-H", host, "logs", ident], capture_output=True).stdout.decode()


def engine_env(project, service, name, host):
    """The environment of a container of `service`, as its own `env` prints it."""
    override = os.path.join(project.dir, "doze-run.yaml")
    write(override, "services:\n  %s:\n%s      entrypoint: [\"/usr/bin/env\", \"-0\"]\n      command: !override []\n"
          % (service, ISOLATE))
    try:
        done = project.run([override], ["up", "--no-deps", "--no-log-prefix", "--no-color", service], name, host)
        if done.returncode != 0:
            raise RuntimeError("up failed for %s: %s" % (service, done.stderr.decode()[-400:]))
        out = container_output(project, override, service, name, host)
        pairs = [entry.strip("\n").split("=", 1) for entry in out.split("\0") if "=" in entry]
        return {k: v for k, v in pairs if k not in ENGINE_ADDS or k in project.case.get("engine_keeps", [])}
    finally:
        project.run([override], ["down", "-v", "--remove-orphans", "-t", "0"], name, host)


def engine_cmd(project, service, name, host):
    """What the engine was given as entry point and command, and what PID 1 sees when there is no entry point."""
    override = os.path.join(project.dir, "doze-run.yaml")
    write(override, "services:\n  %s:\n%s" % (service, ISOLATE))
    result = {}
    try:
        done = project.run([override], ["up", "--no-deps", "--no-start", service], name, host)
        if done.returncode != 0:
            raise RuntimeError("create failed for %s: %s" % (service, done.stderr.decode()[-400:]))
        ident = project.run([override], ["ps", "-a", "-q", service], name, host).stdout.decode().split()[0]
        inspect = subprocess.run(["docker", "-H", host, "inspect", ident, "--format",
                                  "{{json .Config.Entrypoint}}\t{{json .Config.Cmd}}"],
                                 capture_output=True, text=True, check=True).stdout.strip()
        entrypoint, cmd = [json.loads(part) for part in inspect.split("\t")]
        result = {"entrypoint": entrypoint, "cmd": cmd}
    finally:
        project.run([override], ["down", "-v", "--remove-orphans", "-t", "0"], name, host)
    if result.get("entrypoint") is None:
        # No entry point of its own: run a shell as PID 1 that prints its own command line, with the
        # service's command after it, exactly as the engine passes it.
        write(override, "services:\n  %s:\n%s      entrypoint: [\"/bin/sh\", \"-c\", \"cat /proc/1/cmdline; true\", \"--\"]\n"
              % (service, ISOLATE))
        try:
            project.run([override], ["up", "--no-deps", "--no-log-prefix", "--no-color", service], name, host)
            words = container_output(project, override, service, name, host).split("\0")
            if "--" in words:
                tail = words[words.index("--") + 1:]
                result["cmdline"] = tail[:-1] if tail and tail[-1] == "" else tail
        finally:
            project.run([override], ["down", "-v", "--remove-orphans", "-t", "0"], name, host)
    return result


def record(case, compose, host, previous):
    tmp = os.path.realpath(tempfile.mkdtemp(prefix="doze-compose-oracle-"))
    try:
        project = Project(case, compose, tmp)
        result = record_config(project)
        wanted = case.get("engine")
        if wanted and host is None:
            if previous and "engine" in previous:
                result["engine"] = previous["engine"]
        elif wanted and result["ok"]:
            name = "doze-compose-" + re.sub(r"[^a-z0-9_-]", "-", case["name"].lower())
            engine = {"env": {}, "cmd": {}}
            for service in wanted.get("env", []):
                engine["env"][service] = engine_env(project, service, name, host)
            for service in wanted.get("cmd", []):
                engine["cmd"][service] = engine_cmd(project, service, name, host)
            result["engine"] = json.loads(project.clean(json.dumps(engine)))
        return result
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def load_golden(name):
    try:
        with open(os.path.join(CORPUS, name + ".expected.json"), encoding="utf-8") as f:
            return json.load(f)
    except FileNotFoundError:
        return None


def save(name, result):
    with open(os.path.join(CORPUS, name + ".expected.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, indent=1, sort_keys=True, ensure_ascii=False)
        f.write("\n")


def main():
    compose = compose_command()
    version = subprocess.run(compose + ["version"], capture_output=True, text=True, check=True).stdout.strip()
    with open(os.path.join(CORPUS, "cases.json"), encoding="utf-8") as f:
        cases = json.load(f)
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    host = None if "--no-engine" in sys.argv else docker_host()
    wanted = set(args)
    groups = {}
    for case in cases:
        if wanted and case["name"] not in wanted and case.get("group") not in wanted:
            continue
        group = case.get("group")
        previous = (load_golden(group) or {}).get(case["name"]) if group else load_golden(case["name"])
        result = record(case, compose, host, previous)
        print("%-32s %s" % (case["name"], "ok" if result["ok"] else "ERROR " + result["error"][:90]))
        if group:
            # Small cases written inline in cases.json share one golden file, keyed by case name.
            start = (load_golden(group) or {}) if wanted else {}
            groups.setdefault(group, start)[case["name"]] = result
        else:
            save(case["name"], result)
    for group, results in groups.items():
        save(group, results)
    if not wanted:
        engine = ""
        if host:
            done = subprocess.run(["docker", "-H", host, "version", "--format", "{{.Server.Version}}"],
                                  capture_output=True, text=True)
            engine = "Docker Engine %s, image %s (for the cases with an \"engine\" entry)\n" % (done.stdout.strip(), IMAGE)
        write(os.path.join(CORPUS, "ORACLE_VERSION.txt"),
              "The *.expected.json files in this directory were recorded by tests/oracle/record.py with:\n%s\n%s"
              % (version, engine))


if __name__ == "__main__":
    main()
