//! Check the existing play connection after a background/foreground round trip.
use std::time::{Duration, Instant};

const REPLY_WINDOW: Duration = Duration::from_secs(5);
// Allow a non-echoing server's own transport to report failure during recovery. Do not
// treat a much later, unrelated disconnect as a result of foregrounding.
const TRANSPORT_RECOVERY_WINDOW: Duration = Duration::from_secs(45);

#[derive(Debug)]
enum Probe {
    Idle,
    Send {
        deadline: Instant,
    },
    Await {
        replies_needed: u64,
        deadline: Instant,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    None,
    Send,
    Rejoin,
}

/// Owned by one world session; retirement discards its pending replies and retry eligibility.
#[derive(Debug)]
pub(crate) struct ResumeCheck {
    phase: Option<u64>,
    // One startup request precedes all live settings packets on the ordered play stream.
    radius_requests: u64,
    observed_sequence: u64,
    expects_echo: bool,
    inbound_began: Option<Instant>,
    last_inbound: Option<Instant>,
    probe: Probe,
    failed: bool,
}

impl Default for ResumeCheck {
    fn default() -> Self {
        Self {
            phase: None,
            radius_requests: 1,
            observed_sequence: 0,
            expects_echo: false,
            inbound_began: None,
            last_inbound: None,
            probe: Probe::Idle,
            failed: false,
        }
    }
}

impl ResumeCheck {
    pub(crate) fn sent_radius_request(&mut self) {
        self.radius_requests += 1;
    }

    pub(crate) fn transport_failed(&mut self) {
        self.failed = true;
    }

    pub(crate) fn should_retry_failure(&self, phase: u64) -> bool {
        self.failed
            && self.phase.is_some_and(|seen| {
                seen != phase || phase % 2 == 1 || !matches!(self.probe, Probe::Idle)
            })
    }

    fn poll(&mut self, phase: u64, now: Instant, sequence: u64, replies: u64) -> Action {
        let previous = self.phase.replace(phase);
        if phase % 2 == 1 {
            self.probe = Probe::Idle;
            return Action::None;
        }
        let new_traffic = sequence != self.observed_sequence;
        self.observed_sequence = sequence;
        if previous.is_some_and(|previous| previous != phase) {
            // A delayed reply during the check cannot establish that the server
            // consistently acknowledged live requests before this round trip.
            self.expects_echo = replies >= 2 && replies >= self.radius_requests;
            self.inbound_began = None;
            self.last_inbound = None;
            self.probe = Probe::Send {
                deadline: now + REPLY_WINDOW,
            };
        } else if new_traffic && !matches!(self.probe, Probe::Idle) {
            self.inbound_began.get_or_insert(now);
            self.last_inbound = Some(now);
        }
        if matches!(self.probe, Probe::Await { replies_needed, .. } if replies >= replies_needed) {
            self.probe = Probe::Idle;
        }
        let deadline = match self.probe {
            Probe::Idle => return Action::None,
            Probe::Send { deadline } | Probe::Await { deadline, .. } => deadline,
        };
        if now >= deadline {
            let silent = self
                .last_inbound
                .is_none_or(|last| now.duration_since(last) >= REPLY_WINDOW);
            if self.expects_echo || silent {
                self.probe = Probe::Idle;
                return Action::Rejoin;
            }
            if now >= deadline - REPLY_WINDOW + TRANSPORT_RECOVERY_WINDOW {
                self.probe = Probe::Idle;
                return Action::None;
            }
        }
        if matches!(self.probe, Probe::Send { .. }) {
            Action::Send
        } else {
            Action::None
        }
    }

    /// On a server that does not acknowledge live radius requests, keep watching the
    /// transport but let play continue if fresh receive-worker activity spans the window.
    fn covers_gameplay(&self) -> bool {
        !matches!(self.probe, Probe::Idle)
            && (self.expects_echo
                || !self
                    .inbound_began
                    .zip(self.last_inbound)
                    .is_some_and(|(first, last)| last.duration_since(first) >= REPLY_WINDOW))
    }

    fn probe_sent(&mut self, previous_replies: u64) {
        if let Probe::Send { deadline } = self.probe {
            self.sent_radius_request();
            self.probe = Probe::Await {
                replies_needed: self.radius_requests.max(previous_replies.saturating_add(1)),
                deadline,
            };
        }
    }
}

#[cfg(target_os = "ios")]
pub(super) fn poll_session(
    session: &mut super::SessionResources<'_>,
    menu: &mut client_shell::menu::MenuRuntime,
) {
    use bevy::prelude::DetectChangesMut;
    let phase = client_shell::scene_phase();
    if session.controller.retry_on_foreground && phase % 2 == 0 {
        menu.set_checking_connection(false);
        session.controller.retry_on_foreground = false;
        if session.state.fatal_error.0.is_none() {
            bevy::log::debug!("requesting reconnect after foreground connection loss");
            menu.activate(launcher::menu::MenuAction::Reconnect);
        }
        return;
    }
    if !menu.is_launcher()
        || menu.is_connecting()
        || session.controller.local_world
        || session.state.fatal_error.0.is_some()
        || session.state.client_world.transfer_notice.is_some()
    {
        menu.set_checking_connection(false);
        return;
    }
    let id = session.state.runtime.session_id();
    let world = session.state.client_world.bypass_change_detection();
    let Some(radius) = world
        .stream
        .as_ref()
        .and_then(|stream| stream.requested_radius())
        .and_then(|radius| u8::try_from(radius).ok())
    else {
        menu.set_checking_connection(false);
        return;
    };
    let (sequence, replies) = session.network.foreground_probe_progress();
    let action = world.resume.poll(phase, Instant::now(), sequence, replies);
    menu.set_checking_connection(world.resume.covers_gameplay());
    match action {
        Action::None => {}
        Action::Send => {
            let packet = protocol::request_chunk_radius_packet(
                radius,
                render_api::MAX_VIEW_RADIUS_CHUNKS as u8,
            );
            if session.network.send_settings_packet(id, packet).is_ok() {
                bevy::log::debug!("sent foreground connection check for session {id}");
                world.resume.probe_sent(replies);
            }
        }
        Action::Rejoin => {
            // Use the normal disconnect and retry UI. Account changes and user cancellation
            // retain the same priority and checks as pressing Reconnect on the failure screen.
            super::record_fatal_error(
                &mut session.state.fatal_error.0,
                "Connection timed out after returning to the app".into(),
            );
            session.controller.retry_on_foreground = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(now: Instant) -> ResumeCheck {
        let mut check = ResumeCheck::default();
        check.sent_radius_request(); // selected view distance after login
        assert_eq!(check.poll(0, now, 1, 2), Action::None);
        check
    }

    #[test]
    fn only_a_reply_after_older_requests_preserves_the_session() {
        let now = Instant::now();
        let mut check = joined(now);
        check.sent_radius_request();
        assert_eq!(check.poll(2, now, 2, 2), Action::Send);
        check.probe_sent(2);
        assert!(check.covers_gameplay());
        assert_eq!(check.poll(2, now, 3, 3), Action::None);
        assert!(matches!(check.probe, Probe::Await { .. }));
        assert_eq!(check.poll(2, now + REPLY_WINDOW, 4, 4), Action::None);
        assert!(!check.covers_gameplay());
        check.transport_failed();
        assert!(!check.should_retry_failure(2));
    }

    #[test]
    fn backgrounding_again_discards_the_deadline_and_fences_the_previous_probe() {
        let now = Instant::now();
        let mut check = joined(now);
        assert_eq!(check.poll(2, now, 1, 2), Action::Send);
        check.probe_sent(2);
        assert_eq!(check.poll(3, now + REPLY_WINDOW, 1, 2), Action::None);
        let returned = now + REPLY_WINDOW * 4;
        assert_eq!(check.poll(4, returned, 1, 2), Action::Send);
        check.probe_sent(2);
        assert_eq!(check.poll(4, returned + REPLY_WINDOW, 2, 3), Action::None);
        assert_eq!(
            check.poll(4, returned + REPLY_WINDOW * 2, 2, 3),
            Action::Rejoin
        );
        assert_eq!(
            check.poll(4, returned + REPLY_WINDOW * 3, 2, 3),
            Action::None
        );
    }

    #[test]
    fn no_foreground_traffic_rejoins_even_if_the_server_never_echoed_the_radius() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.poll(0, now, 1, 0);
        assert_eq!(check.poll(2, now, 100, 0), Action::Send);
        check.probe_sent(0);
        assert_eq!(check.poll(2, now + REPLY_WINDOW, 100, 0), Action::Rejoin);
    }

    #[test]
    fn active_non_echoing_server_keeps_the_session_and_eventually_disarms_retry() {
        let now = Instant::now();
        let mut check = ResumeCheck::default();
        check.sent_radius_request();
        check.poll(0, now, 1, 1);
        check.poll(2, now, 10, 1);
        check.probe_sent(1);
        for seconds in 1..=TRANSPORT_RECOVERY_WINDOW.as_secs() {
            assert_eq!(
                // The second reply was still outstanding at foreground time.
                check.poll(2, now + Duration::from_secs(seconds), 10 + seconds, 2),
                Action::None
            );
            if seconds == 6 {
                assert!(!check.covers_gameplay());
            }
        }
        assert!(!check.covers_gameplay());
        check.transport_failed();
        assert!(!check.should_retry_failure(2));
    }

    #[test]
    fn only_a_transport_failure_during_the_background_round_trip_arms_retry() {
        let now = Instant::now();
        let mut check = joined(now);
        assert!(!check.should_retry_failure(2));
        check.transport_failed();
        assert!(!check.should_retry_failure(0));
        assert!(check.should_retry_failure(1));
        assert!(check.should_retry_failure(2));
        assert!(!ResumeCheck::default().should_retry_failure(2));
    }
}
