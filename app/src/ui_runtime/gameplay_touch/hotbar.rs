//! One drop per uninterrupted hold on the same occupied hotbar cell.
use std::time::Duration;

use protocol::NetworkItemStack;

const HOLD: Duration = Duration::from_secs(2);

pub(super) struct Hold {
    finger: u64,
    slot: u8,
    stack: NetworkItemStack,
    session: u64,
    start: Duration,
}

impl Hold {
    pub(super) fn begin(
        finger: u64,
        slot: u8,
        stack: Option<&NetworkItemStack>,
        session: u64,
        start: Duration,
    ) -> Option<Self> {
        Some(Self {
            finger,
            slot,
            stack: stack.filter(|stack| !stack.is_empty())?.clone(),
            session,
            start,
        })
    }

    pub(super) fn owns(&self, finger: u64) -> bool {
        self.finger == finger
    }

    pub(super) fn slot(&self) -> u8 {
        self.slot
    }

    pub(super) fn progress(
        &self,
        stack: Option<&NetworkItemStack>,
        session: u64,
        now: Duration,
    ) -> Option<f32> {
        (session == self.session && stack == Some(&self.stack))
            .then(|| (now.saturating_sub(self.start).as_secs_f32() / HOLD.as_secs_f32()).min(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_an_uninterrupted_hold_on_the_original_stack_completes() {
        let stack = NetworkItemStack {
            network_id: 1,
            count: 12,
            ..Default::default()
        };
        let h = Hold::begin(1, 2, Some(&stack), 42, Duration::ZERO).unwrap();
        assert!(h.owns(1));
        assert!(!h.owns(2));
        assert_eq!(h.slot(), 2);
        assert_eq!(h.progress(Some(&stack), 42, HOLD / 2), Some(0.5));
        assert_eq!(h.progress(Some(&stack), 42, HOLD), Some(1.0));
        let replacement = NetworkItemStack {
            stack_network_id: 100,
            ..stack.clone()
        };
        assert_eq!(h.progress(Some(&replacement), 42, HOLD), None);
        assert_eq!(h.progress(None, 42, HOLD), None);
        assert_eq!(h.progress(Some(&stack), 43, HOLD), None);
        assert!(Hold::begin(1, 2, None, 42, Duration::ZERO).is_none());
    }
}
