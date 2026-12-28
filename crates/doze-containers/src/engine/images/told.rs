//! A pull told to everyone listening, not only to the client that asked: each step goes on `events` as a `pull`
//! event naming the image as it was asked for, so a pull started elsewhere (`docker pull`, a build's `FROM`, the
//! app) can be shown while it runs.

use doze_containers_proto::control::PullProgress;
use doze_fs::fs::Fs;

use super::PullEvent;
use crate::engine::Engine;
use crate::state::{ImageRecord, What};

impl PullEvent {
    /// The step as the control protocol says it, naming the image as it was asked for.
    #[must_use]
    pub fn progress(&self, reference: Option<String>) -> PullProgress {
        match self {
            Self::Resolved { layers, bytes } => PullProgress::Resolved {
                layers: u32::try_from(*layers).unwrap_or(u32::MAX),
                bytes: *bytes,
                reference,
            },
            Self::Layer {
                digest,
                state,
                done,
                ..
            } => PullProgress::Layer {
                digest: digest.clone(),
                state: state.as_str().to_owned(),
                done_bytes: *done,
                reference,
            },
        }
    }
}

/// One pull's steps, each handed to those who follow the pull and then told on `events`.
pub(super) struct Told<'a, F: Fs> {
    engine: &'a Engine<F>,
    reference: &'a str,
    /// Hands a step on, and returns it as it was said.
    follow: &'a mut dyn FnMut(PullEvent) -> PullEvent,
    /// A step was told: the end is told too. A pull that asked no registry (the image was here) tells nothing.
    began: bool,
}

impl<'a, F: Fs> Told<'a, F> {
    pub(super) fn new(
        engine: &'a Engine<F>,
        reference: &'a str,
        follow: &'a mut dyn FnMut(PullEvent) -> PullEvent,
    ) -> Self {
        Self {
            engine,
            reference,
            follow,
            began: false,
        }
    }

    pub(super) fn step(&mut self, step: PullEvent) {
        self.began = true;
        let told = (self.follow)(step).progress(Some(self.reference.to_owned()));
        let mut inner = self.engine.lock();
        self.engine.emit(&mut inner, What::Pull(told), None);
    }

    /// The image is here: its view ends the pull on `events` (a failed pull is a `needs-you` notice).
    pub(super) fn ready(&self, image: &ImageRecord) {
        if self.began {
            let view = self.engine.image_view(image);
            let mut inner = self.engine.lock();
            self.engine
                .emit(&mut inner, What::Pull(PullProgress::Ready(view)), None);
        }
    }
}
