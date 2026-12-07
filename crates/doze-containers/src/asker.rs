//! Who is asking: the control client whose request this thread is carrying out, by the name its hello gave (`cli`,
//! `app`, `top`). The control server sets it around each request ([`as_client`]); what the request does on this
//! thread (a wake it causes, a stop) can then say who asked without every call between carrying the name.
//! A Docker call, a published port and the engine's own timers ask as nobody.

use std::cell::RefCell;

thread_local! {
    static CLIENT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs `f` as asked by `client` (an empty name is "a control client" with no name: `control`), and puts back
/// whoever asked before, however `f` ends.
pub(crate) fn as_client<T>(client: &str, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            CLIENT.with(|c| *c.borrow_mut() = before);
        }
    }
    let name = if client.is_empty() { "control" } else { client };
    let _restore = Restore(CLIENT.with(|c| c.borrow_mut().replace(name.to_owned())));
    f()
}

/// The control client this thread is asking for, if it is asking for one.
pub(crate) fn client() -> Option<String> {
    CLIENT.with(|c| c.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::{as_client, client};

    #[test]
    fn a_request_names_its_client_and_puts_the_one_before_back() {
        assert_eq!(client(), None);
        as_client("top", || {
            assert_eq!(client().as_deref(), Some("top"));
            as_client("", || assert_eq!(client().as_deref(), Some("control")));
            assert_eq!(client().as_deref(), Some("top"));
        });
        assert_eq!(client(), None);
        let other = std::thread::spawn(|| as_client("app", client))
            .join()
            .unwrap();
        assert_eq!(other.as_deref(), Some("app"));
        assert_eq!(client(), None, "another thread's client is not this one's");
    }
}
