//! Prints one line per event under the folder it is given: `<kind> <path relative to the folder>`, the kinds as
//! the harness reads them (create, delete, modify, from, to).
use std::path::Path;

use notify::event::{ModifyKind, RenameMode};
use notify::{EventKind, RecursiveMode, Watcher};

fn main() {
    let root = std::env::args().nth(1).unwrap_or_else(|| "/w".into());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx).expect("watcher");
    watcher.watch(Path::new(&root), RecursiveMode::Recursive).expect("watch");
    println!("watching");
    for event in rx.into_iter().flatten() {
        let kind = match event.kind {
            EventKind::Create(_) => "create",
            EventKind::Remove(_) => "delete",
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => "from",
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => "to",
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => "both",
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) => "modify",
            _ => continue,
        };
        let rel = |p: &Path| p.strip_prefix(&root).unwrap_or(p).display().to_string();
        match (kind, event.paths.as_slice()) {
            ("both", [from, to]) => {
                println!("from {}", rel(from));
                println!("to {}", rel(to));
            }
            (_, paths) => {
                for path in paths {
                    println!("{kind} {}", rel(path));
                }
            }
        }
    }
}
