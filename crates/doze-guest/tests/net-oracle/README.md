# The network oracle, as doze-guest's tests use it

Copies from doze's `crates/doze-runspec/tests/oracle` (doze-dev/doze), taken at the repository split (2026-12), when
doze-runspec moved to doze's SDK and this engine to its own repository:

- `net-golden/`: the network scenarios recorded from a real Docker engine;
- `net_compare.rs`, `net_replay.rs`: the code that replays a scenario and compares it with its recording.

doze-runspec's own oracle test is the source of truth: when the recordings or the network model change there, copy them
here again. `tests/linux/netmatrix.rs` builds each scenario with real namespaces and packets and compares it the same way.
