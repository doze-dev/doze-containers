#!/usr/bin/env python3
"""fetch-image.py REGISTRY REPOSITORY TAG ARCH NAME [LAYERS_DIR]

Pulls one platform of a public image without a Docker engine and converts its layers to EROFS, the way the test
images of ring c are laid out:

    LAYERS_DIR/blobs-NAME/      manifest.json and every blob, named by its hex digest
    LAYERS_DIR/out-NAME/        00.erofs, 01.erofs, ... (lowest layer first) and config.json (the image config)

For the x86-64 images of `vmtest rosetta`:

    ./fetch-image.py public.ecr.aws docker/library/alpine 3.20 amd64 alpine-3.20-amd64
    ./fetch-image.py public.ecr.aws docker/library/node 22-slim amd64 node-22-slim-amd64
    ./fetch-image.py public.ecr.aws docker/library/postgres 16 amd64 postgres-16-amd64
    ./fetch-image.py public.ecr.aws docker/library/eclipse-temurin 21-jre amd64 temurin-21-amd64
    ./fetch-image.py mcr.microsoft.com dotnet/sdk 8.0 amd64 dotnet-8-amd64

The registry is asked anonymously (a token is fetched when the registry wants one). `curl` does the transfers.
The conversion is doze-oci's `image_to_erofs` example, which also checks every layer's diff id.
"""
import json
import os
import re
import subprocess
import sys

ACCEPT = ", ".join([
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
])


def curl(args):
    return subprocess.run(["curl", "-fsS", "--retry", "5", "--retry-all-errors"] + args, check=True,
                          stdout=subprocess.PIPE).stdout


def token(registry, repository):
    """The bearer token the registry wants for an anonymous pull, or None if it wants none."""
    head = subprocess.run(["curl", "-sS", "-o", "/dev/null", "-D", "-", f"https://{registry}/v2/"],
                          check=True, stdout=subprocess.PIPE).stdout.decode()
    found = re.search(r'(?im)^www-authenticate:\s*Bearer\s+(.*)$', head)
    if not found:
        return None
    fields = dict(re.findall(r'(\w+)="([^"]*)"', found.group(1)))
    url = f"{fields['realm']}?service={fields.get('service', '')}&scope=repository:{repository}:pull"
    return json.loads(curl([url]))["token"]


def main():
    registry, repository, tag, arch, name = sys.argv[1:6]
    here = os.path.dirname(os.path.abspath(__file__))
    repo = os.path.abspath(os.path.join(here, "../../.."))
    layers = sys.argv[6] if len(sys.argv) > 6 else os.environ["DOZE_LAYERS"]
    blobs, out = os.path.join(layers, f"blobs-{name}"), os.path.join(layers, f"out-{name}")
    os.makedirs(blobs, exist_ok=True)
    bearer = token(registry, repository)
    auth = ["-H", f"Authorization: Bearer {bearer}"] if bearer else []
    base = f"https://{registry}/v2/{repository}"
    top = json.loads(curl(auth + ["-H", f"Accept: {ACCEPT}", f"{base}/manifests/{tag}"]))
    if "manifests" in top:
        wanted = [m for m in top["manifests"]
                  if m.get("platform", {}).get("architecture") == arch and m["platform"].get("os") == "linux"]
        if not wanted:
            sys.exit(f"{repository}:{tag} has no linux/{arch}")
        raw = curl(auth + ["-H", f"Accept: {ACCEPT}", f"{base}/manifests/{wanted[0]['digest']}"])
    else:
        raw = json.dumps(top).encode()
    with open(os.path.join(blobs, "manifest.json"), "wb") as f:
        f.write(raw)
    manifest = json.loads(raw)
    for blob in [manifest["config"]] + manifest["layers"]:
        path = os.path.join(blobs, blob["digest"].split(":")[1])
        if not (os.path.exists(path) and os.path.getsize(path) == blob["size"]):
            # -L: blobs are redirected to storage; curl does not send the token on to another host.
            curl(auth + ["-L", "-o", path, f"{base}/blobs/{blob['digest']}"])
    tool = os.path.join(repo, "target/release/examples/image_to_erofs")
    if not os.path.exists(tool):
        subprocess.run(["cargo", "build", "-q", "--release", "-p", "doze-oci", "--example", "image_to_erofs"],
                       check=True, cwd=repo)
    subprocess.run([tool, blobs, out], check=True)
    config = os.path.join(blobs, manifest["config"]["digest"].split(":")[1])
    with open(config, "rb") as src, open(os.path.join(out, "config.json"), "wb") as dst:
        dst.write(src.read())
    print(f"{out}: {len(manifest['layers'])} layers, linux/{arch}")


if __name__ == "__main__":
    main()
