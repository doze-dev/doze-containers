#!/usr/bin/env python3
"""record-cp.py: what real Docker answers for the copy cases, written as small text files.

Reads crates/doze-guest/tests/cp-golden/cases.txt, makes four containers from alpine:3 on the local engine
(all named doze-guest-cp-*; removed at the end), runs fixture.sh in each, asks the engine's API what each case
says (HEAD, GET and PUT /containers/ID/archive), and writes recorded/NAME.txt. Then the same for `docker diff`
(diff-script.sh, recorded/diff.txt) and `docker export` (recorded/export.txt). tests/linux/archive.rs asks the
agent the same and compares.

Only the standard library is used. The engine's socket is DOCKER_HOST, or the current context's.
"""
import base64
import datetime
import http.client
import io
import json
import os
import re
import socket
import subprocess
import sys
import tarfile
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
GOLDEN = os.path.join(HERE, "../../../crates/doze-guest/tests/cp-golden")
TAG = f"doze-guest-cp-{os.getpid()}"
TAR_TIME = 1_000_000_000


def docker(*args, text=True, check=True, stdin=None):
    done = subprocess.run(["docker", *args], capture_output=True, text=text, input=stdin)
    if check and done.returncode != 0:
        sys.exit(f"docker {' '.join(args)}: {done.stderr}")
    return done.stdout


def engine_socket():
    host = os.environ.get("DOCKER_HOST") or docker(
        "context", "inspect", "--format", "{{.Endpoints.docker.Host}}"
    ).strip()
    return host.removeprefix("unix://")


class Unix(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost")
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(self.path)


def api(method, url, body=None):
    conn = Unix(engine_socket())
    headers = {"Content-Type": "application/x-tar"} if body is not None else {}
    conn.request(method, url, body=body, headers=headers)
    answer = conn.getresponse()
    data = answer.read()
    conn.close()
    return answer.status, answer.headers, data


def clean(text, names):
    for name, ident in names.items():
        text = text.replace(ident, "ID").replace(name, "CONTAINER")
    return text


def message(data, names):
    try:
        return clean(json.loads(data)["message"], names)
    except (ValueError, KeyError):
        return clean(data.decode(errors="replace").strip(), names)


def stat_line(headers):
    raw = headers.get("X-Docker-Container-Path-Stat")
    if raw is None:
        return None
    stat = json.loads(base64.b64decode(raw))
    is_dir = stat["mode"] & (1 << 31)
    size = "-" if is_dir else stat["size"]
    # The engine writes the time in its own zone, with nanoseconds: seconds since the epoch say the same everywhere.
    stamp = re.sub(r"\.\d+", "", stat["mtime"]).replace("Z", "+00:00")
    when = int(datetime.datetime.fromisoformat(stamp).timestamp())
    if when >= 1577836800:
        when = "now"
    return f"stat name={stat['name']} size={size} mode={stat['mode']} mtime={when} linkTarget={stat['linkTarget']}"


KINDS = {
    tarfile.REGTYPE: "file", tarfile.AREGTYPE: "file", tarfile.DIRTYPE: "dir", tarfile.SYMTYPE: "symlink",
    tarfile.LNKTYPE: "hardlink", tarfile.CHRTYPE: "char", tarfile.BLKTYPE: "block", tarfile.FIFOTYPE: "fifo",
}


def entry_line(member):
    kind = KINDS.get(member.type, f"type-{member.type!r}")
    when = member.mtime if member.mtime < 1577836800 else "now"
    line = f"entry {kind} {member.name}{'/' if member.isdir() else ''} {member.mode:o} {member.uid}:{member.gid}"
    line += f" size={member.size} mtime={when}"
    if member.issym() or member.islnk():
        line += f" -> {member.linkname}"
    if member.ischr() or member.isblk():
        line += f" dev={member.devmajor},{member.devminor}"
    for key in sorted(member.pax_headers):
        if key.startswith("SCHILY.xattr."):
            value = member.pax_headers[key].encode("utf-8", "surrogateescape").hex()
            line += f" xattr {key.removeprefix('SCHILY.xattr.')}={value}"
    return line


def listing(data):
    lines = []
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as tar:
        for member in tar:
            lines.append(entry_line(member))
    return lines


def build_tar(entries):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for entry in entries:
            kind, name = entry[0], entry[1]
            info = tarfile.TarInfo(name)
            info.mtime = TAR_TIME
            content = None
            if kind in ("symlink", "hardlink"):
                info.type = tarfile.SYMTYPE if kind == "symlink" else tarfile.LNKTYPE
                info.linkname = entry[2]
                info.mode = 0o777
                rest = [part for part in entry[3:] if isinstance(part, str)]
                if kind == "hardlink" and rest:
                    info.mode = int(rest.pop(0), 8)
                if rest:
                    uid, gid = rest[0].split(":")
                    info.uid, info.gid = int(uid), int(gid)
            else:
                info.mode = int(entry[2], 8)
                uid, gid = entry[3].split(":")
                info.uid, info.gid = int(uid), int(gid)
                if kind == "file":
                    content = (entry[4] + "\n").encode()
                    info.size = len(content)
                elif kind == "dir":
                    info.type = tarfile.DIRTYPE
                elif kind == "fifo":
                    info.type = tarfile.FIFOTYPE
                elif kind == "char":
                    info.type = tarfile.CHRTYPE
                    major, minor = entry[4].split(",")
                    info.devmajor, info.devminor = int(major), int(minor)
            info.pax_headers = {f"SCHILY.xattr.{k}": v for k, v in entry[-1].items()} if isinstance(entry[-1], dict) else {}
            tar.addfile(info, io.BytesIO(content) if content is not None else None)
    return out.getvalue()


def parse_cases(path):
    cases, case = [], None
    for raw in open(path):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        word, _, rest = line.partition(" ")
        if word == "case":
            case = {"name": rest, "on": "main", "steps": []}
            cases.append(case)
        elif word == "on":
            case["on"] = rest
        elif word in ("stat", "get", "show"):
            case["steps"].append((word, rest))
        elif word == "put":
            parts = rest.split()
            case["steps"].append(("put", parts[0], parts[1:], []))
        elif word == "tar":
            parts = rest.split()
            entries = case["steps"][-1][3]
            if parts[0] == "xattr":
                if not isinstance(entries[-1][-1], dict):
                    entries[-1] = (*entries[-1], {})
                value = parts[2]
                if value.startswith("hex:"):
                    value = bytes.fromhex(value[4:]).decode("latin-1")
                entries[-1][-1][parts[1]] = value
            else:
                entries.append(tuple(parts))
        else:
            sys.exit(f"cases.txt: {line}")
    return cases


def run_case(case, ids, names):
    ident = ids[case["on"]]
    out = []
    for step in case["steps"]:
        if step[0] == "show":
            script = open(os.path.join(GOLDEN, "manifest.sh")).read()
            shown = docker("exec", "-u", "0", ident, "sh", "-c", script, "manifest", *step[1].split())
            out += shown.splitlines()
            continue
        query = urllib.parse.urlencode({"path": step[1]})
        url = f"/containers/{ident}/archive?{query}"
        if step[0] == "stat":
            status, headers, data = api("HEAD", url)
            out.append(f"status {status}")
            if status == 200:
                out.append(stat_line(headers))
            else:
                # A HEAD has no body: ask again with GET for the sentence.
                _, _, data = api("GET", url)
                out.append(f"message {message(data, names)}")
        elif step[0] == "get":
            status, headers, data = api("GET", url)
            out.append(f"status {status}")
            if status == 200:
                out.append(stat_line(headers))
                out += listing(data)
            else:
                out.append(f"message {message(data, names)}")
        elif step[0] == "put":
            flags = step[2]
            if "no-overwrite" in flags:
                url += "&noOverwriteDirNonDir=1"
            if "copy-uidgid" in flags:
                url += "&copyUIDGID=1"
            status, _, data = api("PUT", url, body=build_tar(step[3]))
            out.append(f"status {status}")
            if status != 200:
                out.append(f"message {message(data, names)}")
    return out


def main():
    recorded = os.path.join(GOLDEN, "recorded")
    os.makedirs(recorded, exist_ok=True)
    fixture = open(os.path.join(GOLDEN, "fixture.sh")).read()
    volumes = [f"{TAG}-vol", f"{TAG}-rovol", f"{TAG}-stopped-vol", f"{TAG}-ro-vol"]
    ids, names = {}, {}
    try:
        for volume in volumes:
            docker("volume", "create", volume)
        mounts = ["-v", f"{TAG}-vol:/vol", "--tmpfs", "/tmpfs"]
        runs = {
            "main": ["-d", *mounts, "alpine:3", "sleep", "100000"],
            "user": ["-d", "--user", "1000:1000", "alpine:3", "sleep", "100000"],
            "ro": ["-d", "--read-only", "-v", f"{TAG}-ro-vol:/vol", "-v", f"{TAG}-rovol:/rovol:ro", "alpine:3",
                   "sleep", "100000"],
            "stopped": ["-v", f"{TAG}-stopped-vol:/vol", "--tmpfs", "/tmpfs", "alpine:3", "sh", "-c", fixture,
                        "fixture", "/fx"],
        }
        for key, args in runs.items():
            name = f"{TAG}-{key}"
            docker("run", "--name", name, *args)
            ids[key] = docker("inspect", "--format", "{{.Id}}", name).strip()
            names[name] = ids[key]
        docker("exec", "-u", "0", ids["main"], "sh", "-c", fixture, "fixture", "/fx")
        docker("exec", "-u", "0", ids["user"], "sh", "-c", fixture, "fixture", "/fx")
        docker("exec", "-u", "0", ids["ro"], "sh", "-c", fixture, "fixture", "/vol/fx")
        for case in parse_cases(os.path.join(GOLDEN, "cases.txt")):
            lines = run_case(case, ids, names)
            with open(os.path.join(recorded, case["name"] + ".txt"), "w") as out:
                out.write("\n".join(lines) + "\n")
            print(case["name"], len(lines))

        # docker diff, after a script of known changes; the container has exited.
        script = open(os.path.join(GOLDEN, "diff-script.sh")).read()
        name = f"{TAG}-diff"
        docker("run", "--name", name, "alpine:3", "sh", "-c", script)
        names[name] = docker("inspect", "--format", "{{.Id}}", name).strip()
        _, _, data = api("GET", f"/containers/{name}/changes")
        kinds = {0: "C", 1: "A", 2: "D"}
        changes = sorted(f"{kinds[c['Kind']]} {c['Path']}" for c in json.loads(data) or [])
        with open(os.path.join(recorded, "diff.txt"), "w") as out:
            out.write("\n".join(changes) + "\n")
        print("diff", len(changes))

        # docker export of the running container: how entries are named, and what is at the mount points.
        _, _, data = api("GET", f"/containers/{ids['main']}/export")
        keep = ("fx/dir", "fx/link", "fx/file", "fx/empty", "vol", "tmpfs", "proc", "sys", "dev", "etc/hosts",
                "etc/hostname", "etc/resolv.conf", "etc/mtab", ".dockerenv")
        lines = [line for line in listing(data)
                 if any(line.split()[2].rstrip("/") == k or line.split()[2].startswith(k + "/") for k in keep)]
        first = listing(data)[:3]
        with open(os.path.join(recorded, "export.txt"), "w") as out:
            out.write("\n".join(["# the first three entries"] + first + ["# the fixture and the mount points"]
                                + sorted(lines)) + "\n")
        print("export", len(lines))
        with open(os.path.join(recorded, "ENGINE"), "w") as out:
            out.write(docker("version", "--format",
                             "recorded from Docker {{.Server.Version}} ({{.Server.Os}}/{{.Server.Arch}})"))
            out.write(docker("info", "--format", "storage {{.Driver}} {{.DriverStatus}}"))
            out.write("image " + docker("run", "--rm", "--name", f"{TAG}-version", "alpine:3", "cat",
                                        "/etc/alpine-release"))
    finally:
        for name in list(names) + [f"{TAG}-{k}" for k in ("main", "user", "ro", "stopped", "diff")]:
            docker("rm", "-f", name, check=False)
        for volume in volumes:
            docker("volume", "rm", volume, check=False)


if __name__ == "__main__":
    main()
