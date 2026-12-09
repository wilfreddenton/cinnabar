//! Suppress routine winit redraw messages before the console and crash recorder see them.
use std::io::Write;
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::Context};

pub(super) struct RedrawNoise;

impl<S: Subscriber> Layer<S> for RedrawNoise {
    fn event_enabled(&self, event: &Event<'_>, _: Context<'_, S>) -> bool {
        if event.metadata().target() != "winit::platform_impl::ios::app_state" {
            return true;
        }
        let mut noise = RoutineMessage(false);
        event.record(&mut noise);
        !noise.0
    }
}

struct RoutineMessage(bool);

impl Visit for RoutineMessage {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() != "message" {
            return;
        }
        // winit uses the same warning callsite for other event types. Match only
        // the routine event and bound work even for large pretty-printed events.
        let mut text = [0; 96];
        let mut remaining = text.as_mut_slice();
        if write!(remaining, "{value:?}").is_err() {
            return;
        }
        let remaining = remaining.len();
        let len = text.len() - remaining;
        self.0 = matches!(
            &text[..len],
            b"processing `RedrawRequested` during the main event loop"
                | b"processing non `RedrawRequested` event after the main event loop: AboutToWait"
                | b"processing non-`RedrawRequested` event after the main event loop: AboutToWait"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tracing_subscriber::prelude::*;

    #[test]
    fn keeps_other_ios_events_and_other_targets() {
        let delivered = std::sync::Arc::new(AtomicUsize::new(0));
        struct Received(std::sync::Arc<AtomicUsize>);
        impl<S: Subscriber> Layer<S> for Received {
            fn on_event(&self, _: &Event<'_>, _: Context<'_, S>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        const IOS: &str = "winit::platform_impl::ios::app_state";
        let subscriber = tracing_subscriber::registry()
            .with(Received(delivered.clone()))
            .with(RedrawNoise);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: IOS, "processing `RedrawRequested` during the main event loop");
            for event in ["AboutToWait", "Suspended"] {
                tracing::warn!(target: IOS, "processing non `RedrawRequested` event after the main event loop: {event}");
            }
            tracing::warn!(target: IOS, "an unrelated lifecycle warning");
            tracing::info!("processing `RedrawRequested` during the main event loop");
        });
        assert_eq!(delivered.load(Ordering::Relaxed), 3);
    }
}
