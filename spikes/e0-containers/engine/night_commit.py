"""night_commit.py: docker commit against a real container: files added, changed, deleted; --change; the new image
runs and shows them; docker history and inspect say what Docker's would."""
import subprocess
sh = lambda *a: subprocess.run(list(a), capture_output=True, text=True)
N, I = "doze-engine-commit", "doze-engine-committed:1"
sh("docker", "rm", "-f", N); sh("docker", "rmi", "-f", I)
sh("docker", "run", "-d", "--name", N, "public.ecr.aws/docker/library/alpine:3.20", "sleep", "3600")
print(sh("docker", "exec", N, "sh", "-c", "mkdir -p /data/sub && echo hello > /data/sub/a.txt && echo x >> /etc/motd && rm /etc/issue && ln -s /data/sub/a.txt /data/link").stderr)
r = sh("docker", "commit", "-a", "doze", "-m", "made by night_commit", "-c", "ENV MADE=yes", "-c", 'CMD ["cat", "/data/sub/a.txt"]', "-c", "EXPOSE 8080", N, I)
print("commit:", r.returncode, r.stdout.strip(), r.stderr.strip())
print("run:", sh("docker", "run", "--rm", I).stdout.strip())
print("files:", sh("docker", "run", "--rm", I, "sh", "-c", "ls -l /data/link; tail -1 /etc/motd; ls /etc/issue 2>&1; echo $MADE").stdout.strip())
print("inspect:", sh("docker", "image", "inspect", I, "--format", "{{.Author}} | {{.Comment}} | {{.Config.Cmd}} | {{.Config.Env}} | {{.Config.ExposedPorts}} | {{len .RootFS.Layers}}").stdout.strip())
print("history:", sh("docker", "history", "--no-trunc", "--format", "{{.CreatedBy}} {{.Comment}}", I).stdout.strip().splitlines()[:2])
print("diff before:", sh("docker", "diff", N).stdout.strip().splitlines())
sh("docker", "rm", "-f", N); sh("docker", "rmi", "-f", I)
