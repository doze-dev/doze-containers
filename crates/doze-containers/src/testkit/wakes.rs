//! Counts how often a thread of the daemon came back from a wait with nothing to do, so that a test can say
//! what an idle engine costs. Counted per engine: tests run side by side in one process.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

static WAKES: Mutex<Option<HashMap<(usize, &'static str), u64>>> = Mutex::new(None);

fn key<T>(engine: &std::sync::Arc<T>, what: &'static str) -> (usize, &'static str) {
    (std::sync::Arc::as_ptr(engine).cast::<()>() as usize, what)
}

/// A thread serving `engine` woke with nothing to do, in the loop called `what`.
pub fn woke<T>(engine: &std::sync::Arc<T>, what: &'static str) {
    let mut wakes = WAKES.lock().unwrap_or_else(PoisonError::into_inner);
    *wakes
        .get_or_insert_with(HashMap::new)
        .entry(key(engine, what))
        .or_default() += 1;
}

/// `engine` is as new: a count is by the engine's address, which one that is gone leaves to another.
pub fn begin<T>(engine: &std::sync::Arc<T>) {
    let at = std::sync::Arc::as_ptr(engine).cast::<()>() as usize;
    let mut wakes = WAKES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(wakes) = wakes.as_mut() {
        wakes.retain(|(of, _), _| *of != at);
    }
}

/// How many such wakes `engine` has had in `what`.
pub fn of<T>(engine: &std::sync::Arc<T>, what: &'static str) -> u64 {
    let wakes = WAKES.lock().unwrap_or_else(PoisonError::into_inner);
    wakes
        .as_ref()
        .and_then(|w| w.get(&key(engine, what)).copied())
        .unwrap_or(0)
}
