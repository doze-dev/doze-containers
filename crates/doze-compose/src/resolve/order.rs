//! The order to start services in, from `depends_on`.

use std::collections::BTreeMap;

use crate::error::{Error, ErrorKind};
use crate::model::Project;

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Visiting,
    Done,
}

impl Project {
    /// The services that are on, each after everything it depends on. Among services that do not depend on
    /// each other the order is by name, so it is the same every time.
    ///
    /// # Errors
    /// An [`Error`] of kind [`ErrorKind::Cycle`] naming the loop (`a -> b -> a`) when `depends_on` has one,
    /// and of kind [`ErrorKind::Reference`] when a required dependency is not among the services that are on.
    pub fn start_order(&self) -> Result<Vec<String>, Error> {
        let mut marks: BTreeMap<&str, Mark> = BTreeMap::new();
        let mut order = Vec::with_capacity(self.services.len());
        for root in self.services.keys() {
            if marks.contains_key(root.as_str()) {
                continue;
            }
            // Each frame is a service and the dependencies of it still to visit.
            let mut stack: Vec<(&str, Vec<&str>)> = vec![(root, self.dependencies(root)?)];
            marks.insert(root, Mark::Visiting);
            while let Some((name, pending)) = stack.last_mut() {
                let name = *name;
                let Some(next) = pending.pop() else {
                    marks.insert(name, Mark::Done);
                    order.push(name.to_owned());
                    stack.pop();
                    continue;
                };
                match marks.get(next) {
                    Some(Mark::Done) => {}
                    Some(Mark::Visiting) => return Err(cycle(&stack, next)),
                    None => {
                        marks.insert(next, Mark::Visiting);
                        stack.push((next, self.dependencies(next)?));
                    }
                }
            }
        }
        Ok(order)
    }

    /// The dependencies of a service that are on, last name first (they are popped from the end).
    fn dependencies(&self, name: &str) -> Result<Vec<&str>, Error> {
        let Some(service) = self.services.get(name) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for (dependency, how) in service.depends_on.iter().rev() {
            if self.services.contains_key(dependency) {
                out.push(dependency.as_str());
            } else if how.required {
                let path = format!("services.{name}.depends_on.{dependency}");
                let message =
                    format!("service {name:?} depends on {dependency:?}, which is not on");
                return Err(Error::new("", &path, ErrorKind::Reference, message));
            }
        }
        Ok(out)
    }
}

fn cycle(stack: &[(&str, Vec<&str>)], back_to: &str) -> Error {
    let start = stack
        .iter()
        .position(|(name, _)| *name == back_to)
        .unwrap_or(0);
    let mut names: Vec<&str> = stack.iter().skip(start).map(|(name, _)| *name).collect();
    names.push(back_to);
    let first = names.first().copied().unwrap_or(back_to);
    let last = names.iter().rev().nth(1).copied().unwrap_or(back_to);
    let path = format!("services.{last}.depends_on.{first}");
    let message = format!("`depends_on` goes in a circle: {}", names.join(" -> "));
    Error::new("", &path, ErrorKind::Cycle, message)
}
