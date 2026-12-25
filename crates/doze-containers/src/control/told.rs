//! A logged happening as the control protocol's event.

use doze_containers_proto::control::{Event, EventKind, NeedsYouView};
use doze_fs::fs::Fs;

use crate::engine::Engine;
use crate::state::{Happening, What};

/// A logged happening as the control protocol's event, with the container's state as it is now.
/// The engine's own containers (its builder) are never told, as they are never listed.
pub(crate) fn event_of<F: Fs>(engine: &Engine<F>, happening: &Happening) -> Option<Event> {
    if happening
        .docker
        .as_ref()
        .is_some_and(|d| doze_containers_proto::labels::is_managed(&d.attributes))
    {
        return None;
    }
    let kind = match &happening.what {
        What::Engine => EventKind::Engine(engine.engine_view()),
        What::Container { id } => {
            EventKind::Container(Box::new(engine.view(&engine.inspect(id).ok()?)))
        }
        What::ContainerRemoved { id } => EventKind::ContainerRemoved { id: id.clone() },
        What::ExecExited {
            stream,
            exit_code,
            container,
        } => EventKind::ExecExited {
            stream: stream.clone(),
            exit_code: *exit_code,
            container: container.clone(),
        },
        What::Pull(progress) => EventKind::Pull(progress.clone()),
        What::Wake {
            cause,
            took_ms,
            stages,
            container,
            client,
        } => EventKind::Wake {
            cause: cause.clone(),
            took_ms: *took_ms,
            stages: stages.clone(),
            container: container.clone(),
            client: client.clone(),
        },
        // A notice that ended is sent with the sentence it takes back. A line logged before that sentence was
        // kept (by an engine before this one) has none, and is not sent: as then.
        What::NeedsYou {
            kind,
            subject,
            fault,
            was,
            details,
            since_ms,
        } => EventKind::NeedsYou(NeedsYouView {
            fault: fault.clone().or_else(|| was.clone())?,
            kind: kind.clone(),
            subject: subject.clone(),
            cleared: fault.is_none(),
            since_ms: *since_ms,
            details: details.clone(),
        }),
        What::Image(view) => EventKind::Image(view.clone()),
        What::ImageRemoved { digest } => EventKind::ImageRemoved {
            digest: digest.clone(),
        },
        What::Volume(view) => EventKind::Volume(view.clone()),
        What::VolumeRemoved { name } => EventKind::VolumeRemoved { name: name.clone() },
        What::Disk { disk, reclaimable } => EventKind::Disk {
            disk: *disk,
            reclaimable: reclaimable.clone(),
        },
        What::Other => return None,
    };
    Some(Event {
        seq: happening.seq,
        at_ms: happening.at_nanos / 1_000_000,
        kind,
    })
}
