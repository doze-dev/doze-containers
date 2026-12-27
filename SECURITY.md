# Security

## Reporting a vulnerability

Report it privately, through GitHub: open this repository's **Security** tab and choose **Report a vulnerability**. Only
the maintainers see the report. We work out the fix with you there before anything is public, so please do not open an
issue or a pull request for it.

Tell us:

- the version (`dzc --version`) or commit, and the operating system;
- the command, image or compose file, and the steps that show the problem;
- what somebody could do with it.

## What counts

The engine runs other people's images on a developer's computer. The reports that matter most are about a container, an
image or another person getting further than they should:

- a container without extra privileges that gets out: into the virtual machine or the Linux host, or to a folder it was
  not given;
- an image, a build or an archive that writes outside its place, crashes the engine, or makes it take memory without
  limit;
- another user of the computer, or somebody on the network, who can use the engine or read what it holds;
- a registry's login, a proxy's password or a secret in a log, or in a file that others can read;
- a package or its install scripts doing more as root than they say.

Some things are by design, and [docs/security.md](docs/security.md) describes them: `--privileged` takes the walls away,
the group `doze-containers` on Linux is as good as root, and a container can reach the ports of your own computer.

## Supported versions

Fixes go into the latest release. There are no long-term support branches.
