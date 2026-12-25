# 0014. Nothing on a wake path retries by itself, with one exception

Status: the rule is PLAN 4 and D20's; the exception was taken while building (29 Nov 2026), for the owner to
confirm (STATUS.md, "Taken here, for the owner to confirm").

## Context

A timeout and a retry on the wake path hide a slow or broken wake behind a number and make the worst case worse
(Kiri's NAT connect has one). But after a wake, a container's server may not have called `listen` yet, and
nothing in Linux or the guest protocol says when it has.

## Decision

- No step of a wake (helper, boot, agent greeting, clock, reconcile, network, prepare, start) is tried again by
  itself; a failed wake is reported (`EngineView.problem` carries the last one) and the next request starts a
  new one.
- The one exception: the first connection to a published port of a container just woken waits for the program to
  listen. The agent tries the connect again after 2 ms, then 4, 8, up to 100 ms between tries, for at most 30 s
  (`doze-guest/src/linux/net/dialwait.rs`). A container that was already awake is dialled once.

## Consequences

- A browser that waits more than 1 s on a wake gets a waking page with `Refresh: 1`; other clients are held.
- The wait is for the service, not for the engine.
- A wait of the same kind (7 Dec 2026): a DNS question a container asks before the VM's first lease (its first
  130 to 260 ms) waits for the lease, up to 1 s after the VM's DHCP client began, instead of being answered SERVFAIL
  at once (a VM with no network by then still gets SERVFAIL at once); nothing is asked twice
  (`doze-guest/src/linux/net/dns.rs`).
- Also kept, outside the wake path: a bounded retry when re-binding a port this engine released less than 5 s ago
  (up to 1 s; see ARCHITECTURE.md, "Known workarounds").

## Evidence

- [PLAN.md](../PLAN.md), section 4 ("do not put a timeout and retry on the wake path") and 4.2;
  [UX.md](../UX.md), D20.
- `doze-containers-policy`: property tests that nothing on the wake path retries by itself ([STATUS.md](../STATUS.md)).
- [notes/HISTORY.md](../../../../crates/doze-containers/notes/HISTORY.md), "Pass 2", "Decisions taken alone"
  (the first form, a 3 ms redial in the engine), and "1 Dec, 04:05-05:35" (the wait moved into the agent).

## Amended 9 Dec 2026 (N2)

The exception covers a container **started** in the last 30 s, not only one woken from sleep: its connections wait
for the port the same way, by the dial port rather than NAT for that while. A doze stack's container is started by the
stack's daemon when the stack wakes it (the engine sees a start, not a wake), so its first request through doze's front
door was dialled once, refused while the program was still starting, and answered 502 in about 0.1 s. Nothing says
when the program first listened (a dial-port session is handed back before the guest connects), so the window is
time alone. Test: `a_freshly_started_containers_first_connection_waits_for_its_program_to_listen` (fails on 0.1.1);
on a real Mac, `spikes/e0-containers/stack/first-request.sh`: 0.1.1 an empty reply in 0.04 s, now 200 in 2.1 s for a
container whose server starts 2 s late.

## Amended 23 Dec 2026 (0027)

The wait is no longer 30 s from the start: it lasts while the container has time left to become ready and the port is not
known to listen, which the engine now asks the agent.
