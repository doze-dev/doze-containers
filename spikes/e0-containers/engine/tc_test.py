# Testcontainers for Python against our engine: ../s2/tc_test.py with the image from public.ecr.aws. Run with
# TESTCONTAINERS_RYUK_DISABLED=true: Ryuk bind-mounts the engine's socket into a container, which needs the
# agent's socket-forwarding request.
import urllib.request
from testcontainers.core.container import DockerContainer
from testcontainers.core.waiting_utils import wait_for_logs
with DockerContainer("public.ecr.aws/docker/library/nginx:alpine").with_exposed_ports(80).with_kwargs(labels={"dev.doze.s2": "1"}) as c:
    wait_for_logs(c, "start worker process", timeout=30)
    port = c.get_exposed_port(80); host = c.get_container_host_ip()
    print("mapped", host, port, urllib.request.urlopen(f"http://{host}:{port}").status)
    print("exec:", c.exec("nginx -v"))
print("done")
