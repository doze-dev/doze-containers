//! The warm window as a setting: read at start from `settings.json` in the state directory (a kept setting wins
//! over the daemon's `--warm-secs`, which is the default until one is set), changed by `engine.warm` and kept there,
//! and told as `EngineView::warm_secs`.

use std::sync::Arc;

use doze_containers_policy::{Vm, WarmWindow};
use doze_containers_proto::Fault;
use doze_containers_proto::control::EngineView;
use doze_fs::fs::Fs;

use crate::config::Config;
use crate::engine::Engine;
use crate::settings::Settings;
use crate::state::What;
use crate::util::now_ms;

/// The window a setting of `secs` is (`None`: the VM never sleeps by itself).
pub(crate) fn window(secs: Option<u64>) -> WarmWindow {
    secs.map_or(WarmWindow::Always, |s| {
        WarmWindow::For(s.saturating_mul(1000))
    })
}

/// The warm window as `EngineView::warm_secs` says it: `None` when the VM never sleeps by itself.
pub(crate) fn secs_of(vm: &Vm) -> Option<u64> {
    match vm.warm() {
        WarmWindow::Off => Some(0),
        WarmWindow::For(ms) | WarmWindow::Adaptive(ms) => Some(ms / 1000),
        WarmWindow::Always => None,
    }
}

/// The window to start with: the kept setting, or the daemon's flag.
pub(crate) fn initial(kept: &Settings, config: &Config) -> WarmWindow {
    kept.warm_secs
        .map_or(WarmWindow::For(config.warm_ms), window)
}

impl<F: Fs> Engine<F> {
    /// `engine.warm`: the window is kept in `settings.json` (beside the other settings, which stay), then put in
    /// force; a VM idle for longer than the new
    /// window goes to sleep now (on schedule: it is not said to have slept early).
    ///
    /// # Errors
    /// `host` when the setting cannot be written (nothing changes then).
    pub fn set_warm(self: &Arc<Self>, secs: Option<u64>) -> Result<EngineView, Fault> {
        self.keep_settings(|kept| {
            kept.warm_secs = Some(secs);
            Ok(())
        })?;
        let _ = self.settle_vm(None, |vm| vm.set_warm(window(secs), now_ms()));
        self.schedule_vm_tick();
        {
            let mut inner = self.lock();
            self.emit(&mut inner, What::Engine, None);
        }
        Ok(self.engine_view())
    }
}

#[cfg(test)]
mod tests {
    use doze_containers_policy::{Vm, WarmWindow};

    use super::{secs_of, window};

    #[test]
    fn a_setting_is_a_window_and_says_itself_back() {
        for secs in [Some(0), Some(300), Some(1800), None] {
            assert_eq!(secs_of(&Vm::new(window(secs))), secs, "{secs:?}");
        }
        assert_eq!(secs_of(&Vm::new(WarmWindow::Off)), Some(0));
    }
}
