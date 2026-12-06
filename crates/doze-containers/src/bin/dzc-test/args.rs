//! `dzc-test`'s flags: the few of `docker`'s that the engine's own client needs.

/// Flags of `run`, `create` and `exec`, and what is left.
#[derive(Default)]
pub(crate) struct Flags {
    pub(crate) detach: bool,
    pub(crate) stdin: bool,
    pub(crate) tty: bool,
    pub(crate) rm: bool,
    pub(crate) force: bool,
    pub(crate) all: bool,
    pub(crate) follow: bool,
    pub(crate) name: Option<String>,
    pub(crate) env: Vec<String>,
    pub(crate) volumes: Vec<String>,
    pub(crate) sleep: Option<u32>,
    pub(crate) tail: Option<u64>,
    pub(crate) time: Option<u32>,
    pub(crate) signal: Option<String>,
    pub(crate) since: Option<u64>,
    pub(crate) rest: Vec<String>,
}

pub(crate) fn flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags::default();
    let mut args = args.iter();
    let value = |args: &mut std::slice::Iter<'_, String>, flag: &str| {
        args.next()
            .cloned()
            .ok_or_else(|| format!("{flag} needs a value"))
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-d" => f.detach = true,
            "-i" => f.stdin = true,
            "-t" if f.rest.is_empty()
                && args.len() > 0
                && args
                    .as_slice()
                    .first()
                    .is_some_and(|n| n.parse::<u32>().is_ok()) =>
            {
                f.time = value(&mut args, "-t")?.parse().ok()
            }
            "-t" => f.tty = true,
            "-it" | "-ti" => (f.stdin, f.tty) = (true, true),
            "--rm" => f.rm = true,
            "-f" => (f.force, f.follow) = (true, true),
            "-a" => f.all = true,
            "--name" => f.name = Some(value(&mut args, "--name")?),
            "-e" => f.env.push(value(&mut args, "-e")?),
            "-v" => f.volumes.push(value(&mut args, "-v")?),
            "-s" => f.signal = Some(value(&mut args, "-s")?),
            "--sleep" => f.sleep = value(&mut args, "--sleep")?.parse().ok(),
            "--tail" => f.tail = value(&mut args, "--tail")?.parse().ok(),
            "--since" => f.since = value(&mut args, "--since")?.parse().ok(),
            _ => {
                f.rest.push(arg.clone());
                f.rest.extend(args.by_ref().cloned());
            }
        }
    }
    Ok(f)
}
