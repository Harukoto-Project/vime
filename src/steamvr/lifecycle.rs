use std::time::{Duration, Instant};

pub const CHECK_INTERVAL: Duration = Duration::from_secs(2);
pub const SETTLE_DELAY: Duration = Duration::from_secs(3);
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Loss {
    Quit,
    Unresponsive,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Phase {
    #[default]
    Disabled,
    Connected,
    TearingDown {
        awaiting_exit: bool,
    },
    Waiting {
        awaiting_exit: bool,
    },
    Connecting,
}

#[derive(Debug, Default)]
pub struct Reconnect {
    phase: Phase,
    failures: u32,
    next_check: Option<Instant>,
    server_seen: bool,
    reopen_keyboard: bool,
}

impl Reconnect {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn connected(&mut self) -> bool {
        let reopen = self.reopen_keyboard;
        *self = Self {
            phase: Phase::Connected,
            ..Self::default()
        };
        reopen
    }

    pub fn lost(&mut self, loss: Loss, keyboard_visible: bool) {
        if self.phase != Phase::Connected {
            return;
        }
        self.phase = Phase::TearingDown {
            awaiting_exit: loss == Loss::Quit,
        };
        self.reopen_keyboard = keyboard_visible;
    }

    pub fn torn_down(&mut self, now: Instant) {
        if let Phase::TearingDown { awaiting_exit } = self.phase {
            self.phase = Phase::Waiting { awaiting_exit };
            self.failures = 0;
            self.server_seen = false;
            self.next_check = Some(now + CHECK_INTERVAL);
        }
    }

    pub fn disconnect(&mut self) {
        *self = Self::default();
    }

    pub fn failed(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        self.phase = Phase::Waiting {
            awaiting_exit: false,
        };
        self.server_seen = true;
        self.next_check = Some(now + backoff(self.failures));
    }

    pub fn poll(&mut self, now: Instant, server_running: impl FnOnce() -> bool) -> bool {
        let Phase::Waiting { awaiting_exit } = self.phase else {
            return false;
        };
        if self.next_check.is_some_and(|next| now < next) {
            return false;
        }
        self.next_check = Some(now + CHECK_INTERVAL);
        if !server_running() {
            self.phase = Phase::Waiting {
                awaiting_exit: false,
            };
            self.server_seen = false;
            self.failures = 0;
        } else if !awaiting_exit {
            if self.server_seen {
                self.phase = Phase::Connecting;
                self.next_check = None;
                return true;
            }
            self.server_seen = true;
            self.next_check = Some(now + SETTLE_DELAY);
        }
        false
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        match self.phase {
            Phase::Waiting { .. } => self
                .next_check
                .map(|next| next.saturating_duration_since(now)),
            _ => None,
        }
    }
}

fn backoff(failures: u32) -> Duration {
    CHECK_INTERVAL
        .saturating_mul(1 << failures.saturating_sub(1).min(4))
        .min(MAX_BACKOFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(reconnect: &mut Reconnect, now: &mut Instant, running: bool) -> bool {
        *now += reconnect.wait(*now).unwrap();
        reconnect.poll(*now, || running)
    }

    #[test]
    fn a_restart_goes_through_teardown_waiting_retry_and_restoration() {
        let mut now = Instant::now();
        let mut reconnect = Reconnect::default();
        assert!(!reconnect.connected());
        reconnect.lost(Loss::Quit, true);
        assert_eq!(
            reconnect.phase(),
            Phase::TearingDown {
                awaiting_exit: true
            }
        );
        assert!(!reconnect.poll(now, || panic!("no probe during teardown")));
        reconnect.torn_down(now);
        assert_eq!(
            reconnect.phase(),
            Phase::Waiting {
                awaiting_exit: true
            }
        );

        for _ in 0..3 {
            assert!(!step(&mut reconnect, &mut now, true));
        }
        assert!(!step(&mut reconnect, &mut now, false));
        assert_eq!(
            reconnect.phase(),
            Phase::Waiting {
                awaiting_exit: false
            }
        );
        assert!(!step(&mut reconnect, &mut now, false));

        assert!(!step(&mut reconnect, &mut now, true));
        assert_eq!(reconnect.wait(now), Some(SETTLE_DELAY));
        assert!(step(&mut reconnect, &mut now, true));
        assert_eq!(reconnect.phase(), Phase::Connecting);

        reconnect.failed(now);
        assert_eq!(reconnect.wait(now), Some(CHECK_INTERVAL));
        assert!(step(&mut reconnect, &mut now, true));
        assert!(reconnect.connected());
        assert_eq!(reconnect.phase(), Phase::Connected);
        assert_eq!(reconnect.wait(now), None);
        assert!(!reconnect.connected());
    }

    #[test]
    fn the_probe_waits_for_its_interval() {
        let now = Instant::now();
        let mut reconnect = Reconnect::default();
        reconnect.failed(now);
        assert!(!reconnect.poll(now, || panic!("probed too early")));
    }

    #[test]
    fn repeated_failures_back_off_up_to_a_limit_and_reset_when_steamvr_exits() {
        let mut now = Instant::now();
        let mut reconnect = Reconnect::default();
        for seconds in [2, 4, 8, 16, 30, 30] {
            reconnect.failed(now);
            assert_eq!(reconnect.wait(now), Some(Duration::from_secs(seconds)));
        }
        assert!(!step(&mut reconnect, &mut now, false));
        assert_eq!(reconnect.wait(now), Some(CHECK_INTERVAL));
        reconnect.failed(now);
        assert_eq!(reconnect.wait(now), Some(CHECK_INTERVAL));
    }

    #[test]
    fn an_unresponsive_session_reconnects_without_waiting_for_an_exit() {
        let mut now = Instant::now();
        let mut reconnect = Reconnect::default();
        reconnect.connected();
        reconnect.lost(Loss::Unresponsive, false);
        reconnect.torn_down(now);
        assert!(!step(&mut reconnect, &mut now, true));
        assert!(step(&mut reconnect, &mut now, true));
        assert!(!reconnect.connected());
    }

    #[test]
    fn a_manual_disconnect_stops_every_automatic_retry() {
        let now = Instant::now();
        let mut reconnect = Reconnect::default();
        reconnect.connected();
        reconnect.disconnect();
        reconnect.lost(Loss::Quit, true);
        reconnect.torn_down(now);
        assert_eq!(reconnect.phase(), Phase::Disabled);
        assert!(!reconnect.poll(now + MAX_BACKOFF, || panic!("disabled")));
        reconnect.failed(now);
        assert!(matches!(reconnect.phase(), Phase::Waiting { .. }));
        reconnect.disconnect();
        assert_eq!(reconnect.wait(now), None);
    }
}
