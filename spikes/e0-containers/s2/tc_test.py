# Testcontainers for Python against the proxied engine: a container with a wait strategy and a mapped port, with Ryuk (the cleanup
# helper that mounts the engine socket) enabled by default.
import os, time, urllib.request
from testcontainers.core.container import DockerContainer
from testcontainers.core.waiting_utils import wait_for_logs
with DockerContainer("nginx:alpine").with_exposed_ports(80).with_kwargs(labels={"dev.doze.s2": "1"}) as c:
    wait_for_logs(c, "start worker process", timeout=30)
    port = c.get_exposed_port(80); host = c.get_container_host_ip()
    print("mapped", host, port, urllib.request.urlopen(f"http://{host}:{port}").status)
    print("exec:", c.exec("nginx -v"))
print("done")
