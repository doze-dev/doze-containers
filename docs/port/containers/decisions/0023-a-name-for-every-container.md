# 0023. A name for every container, reached through the engine

Status: coordinator, 8 Dec 2026 (track N2, "make sure the UX pertaining to containers and dns names is solid"). The
design went first; the coordinator's calls are below.

## Context

Until now a container had a `.doze` name only while it published a port (`-p`): `web.containers.doze` was the
engine's listener for that port. OrbStack names every container (`name.orb.local`, by its own address, with direct
IP access switched on) and finds the web port at the first connection; Kiri names every container too
(`name.kiri.local`). A container with no `-p` had no name here, and `http://<name>` went to a port picked from a
fixed list.

## Decision

- **Every container is named**: `<name>.containers.doze`, a Compose service `svc.project.containers.doze`, published
  ports or not. Not named: a doze stack's (its stack names it), and one with `--label dev.doze.names=off`.
- **The Mac reaches a container's own ports through the engine, never by publishing them.** Each TCP port the
  container exposes (its image's `EXPOSE`, `--expose`) or publishes is a listener of the engine on the doze network's
  gateway address, and the network daemon translates `<name>:<port>` to it, as for every doze service
  (`Lease::listen`). The connection goes into the VM by the agent's dial port. The firewall policy says which
  containers the dial port may reach on any port (`Policy::named`); no firewall rule comes of it. A connection wakes a
  sleeping container as one to a published port does.
- **The front door's route is one more listener per container.** Its first connection wakes the container if it
  sleeps and finds the web port: the agent lists the container's listening TCP ports (`listening`, from its own
  namespace's `/proc/net/tcp*`, loopback-only ports left out), and the engine sends each, in order (a label's port,
  the exposed ones, the usual web ports, the rest), a TLS client hello, then a plain `GET` with User-Agent
  `doze-port-detection` if it said neither. The first that answers HTTP wins, else the first that answers TLS; the
  route then moves to `https+insecure://…`, and the front door speaks TLS to it. Kept until the container starts
  again. `--label dev.doze.http-port=8080` (or `8443:https`) fixes it with no probe.
- **Extra names by label**: `dev.doze.domains=api.containers.doze,docs.containers.doze@8080`. Allowed: names under
  `containers.doze`, or under the container's own name; nothing else (no stack's name, no apex, no `*`: every name
  already answers the names under it), and not a name under another container's own. Refusals are said in words, in
  the daemon's log and in the container's view (`names[].refused`). The rule is the zone's, in doze-names
  (`labels.rs`, fuzzed).
- **The index**: `containers.doze` is held while any container is named, exact (`Lease::exact`): a typo such as
  `dbb.containers.doze` stays unknown to psql and its kind. The front door draws the page (doze).

## Consequences

- **Security.** A container's exposed ports are reachable from this Mac by its name without `-p`, as OrbStack's
  are. Never from the LAN: the listeners are on the doze network's gateway address, which only this Mac reaches, and
  the front door refuses other machines. `dev.doze.names=off` takes a container out.
- **Idle cost.** One thread per name listener, parked in `accept`, 128 KiB of stack; no timer, no polling. The daemon
  already stayed while any container ran (each holds its listeners). The probe runs only at a name's first
  connection through the front door.
- **Speed.** A name's connection goes by the dial port (vsock, about 1.2 GB/s in all), never NAT: nothing is
  published for the VM's DNAT to take. Measured: STATUS.md, "Names for every container".
- **Not covered**: UDP by name; a port the container neither exposes nor was found listening on at the first front
  door connection; names on Linux (unchanged: off); an older agent (no `listening`: the exposed ports alone, and with
  no dial port, a web port by its number).

## Evidence

- `engine::names` tests (a registry of the tests' own), `tests::names` (the fake guest: the front listener carries
  to port 80; a container with nothing listening is answered 502 in words), `doze_guest::webprobe` tests and
  `fuzz_webprobe`; the client hello answered with a server hello by a Bun TLS server and LibreSSL's `s_server`.
- `spikes/e0-containers/names/names-e2e-darwin.sh` (the owner's run through `~/.doze`).

## Amended 9 Dec 2026 (N2, from the owner's run of engine 0.1.1)

- **The front door's route names the name's own address.** It was the listener's address at the gateway, which no
  program on the Mac can connect to: the network daemon translates only connections to a name's address. https by
  name, an https-only container and a label's name timed out or answered nothing (e2e 2, 5a, 8c, 8e, 8f). Each route
  listener is now one of the name's ports (the highest not used there) and the route is `<address>:<that port>`.
- **80 and 443 at a name are the front door's.** A container's exposed or published-to-itself 80 or 443 is no longer
  listened for at its name: on a Mac the name's address is its own, so it took http from the front door
  (`http://tls.containers.doze` reached an exposed 80 nothing listened on). They are still probed first for the web
  port. Raw TCP to port 80 by name now goes through the front door, which speaks HTTP.
- Tests: `where_names_are_translated_the_front_doors_route_is_the_names_own_address_and_a_registered_port` (fails on
  0.1.1), `the_front_doors_ports_are_not_listened_for_at_a_name_but_are_probed_first`. On the owner's Mac, with the
  network helper still from 6 Dec: e2e 1, 2, 3, 4b, 5a to 5c, 6, 7, 8a to 8g pass.

## Amended 12 Dec 2026 (the ports a container listens on)

- **A port found listening is reached at the name too.** The engine now asks the agent which ports each running
  container listens on (`listening`) a second after its start, at 5 and 15 s, and with each `stats` it asks anyway
  (the load check every 30 s while containers run, a meter while a window shows them), at most once every 10 s per
  container; never by a timer of its own, and never of a sleeping container. Each port found that the name does not
  answer on (not 80 or 443) becomes one more listener of the name, as an exposed port's is, and one more port in the
  name's view (`names[].ports`), so `api.blog.containers.doze:3000` reaches an API on 3000 that was never exposed or
  published. The list itself is in the container's view (`listening`), kept while it sleeps; the app and the live
  view say each port and where it is reached. This closes the owner's Names UX gap 1 of 8 Dec ("no `-p` needed").
- **Only added during a run.** A port the container stops listening on keeps its listener until the container stops
  (a connection there is refused by the container, as with an exposed port nothing listens on); the next start plans
  the name from its exposed and published ports again and the looks add what it listens on then. A sleeping
  container keeps its listeners, so a connection to a learned port wakes it like any other.
- **Only where the name is translated** (its own 198.19 address). Where the name is 127.0.0.1 a port there would be
  this Mac's, not the container's, so nothing is added.
- **Idle cost.** One more thread per learned port, parked in `accept` (the name listener's 128 KiB stack, as for an
  exposed port); one `listening` request (a read of the container's `/proc/net/tcp*` in the guest) per container at
  most every 10 s while something already samples, three after a start. No new timer while the engine is idle.
- **Security** is unchanged in kind: a learned port is reachable from this Mac by its name, as an exposed one is;
  never from the LAN (the listeners are on the doze network's gateway). A server bound to the container's loopback
  alone is not listed and not reached.
- **Not covered**: a UDP port found listening (the look reads TCP only; an exposed or published UDP port is reached
  by name, decision 0026); removing a learned port's listener before the container stops; names on Linux.
- Tests: `a_port_found_listening_is_added_to_a_translated_names_ports_once_and_never_the_front_doors`,
  `without_the_network_a_port_found_listening_is_not_added`, `tests::listening`. The real Mac:
  `names-e2e-darwin.sh` check 8k (the owner's run: it needs `~/.doze`'s network daemon and front door).
