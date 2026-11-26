//! Pure on-demand start/stop state machine: no I/O, time is passed in.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Start,
    Stop,
}

pub struct OnDemand {
    grace: Duration,
    consumer_active: bool,
    session_ready: bool,
    streaming: bool,
    start_sent: bool,
    stop_sent: bool,
    blocked: bool,
    stop_at: Option<Instant>,
}

impl OnDemand {
    pub fn new(grace: Duration) -> Self {
        Self {
            grace,
            consumer_active: false,
            session_ready: false,
            streaming: false,
            start_sent: false,
            stop_sent: false,
            blocked: false,
            stop_at: None,
        }
    }

    /// `count` is the number of consumers of the loopback device; any
    /// non-zero value means a consumer is active.
    pub fn on_usage(&mut self, count: u32, now: Instant) {
        let active = count > 0;
        if active {
            if !self.consumer_active {
                // 0 -> 1: an error stop no longer blocks.
                self.blocked = false;
            }
            self.stop_at = None;
            // An unanswered Stop must not suppress the next one.
            self.stop_sent = false;
        } else if self.consumer_active {
            self.stop_at = Some(now + self.grace);
        }
        self.consumer_active = active;
    }

    /// Authenticated and connected. Losing the session forgets what we sent;
    /// the consumer and blocked state are kept.
    pub fn on_session(&mut self, ready: bool) {
        self.session_ready = ready;
        if !ready {
            self.streaming = false;
            self.start_sent = false;
            self.stop_sent = false;
        }
    }

    pub fn on_phone_started(&mut self) {
        self.streaming = true;
        self.start_sent = false;
    }

    /// The phone reports a stream while no consumer is active (e.g. one left
    /// running across a daemon restart): stop it after the grace period
    /// unless a consumer appears. Does nothing if a consumer is active or a
    /// stop is already scheduled or sent.
    pub fn arm_idle_stop(&mut self, now: Instant) {
        if !self.consumer_active && self.stop_at.is_none() && !self.stop_sent {
            self.stop_at = Some(now + self.grace);
        }
    }

    /// `requested == false` (error or phone-side stop) blocks auto-start
    /// until the next usage 0 -> 1 or a manual start.
    pub fn on_phone_stopped(&mut self, requested: bool) {
        self.streaming = false;
        self.start_sent = false;
        self.stop_sent = false;
        self.stop_at = None;
        if !requested {
            self.blocked = true;
        }
    }

    /// Only clears `blocked`; it never causes a Start by itself without an
    /// active consumer (and a manual start with no consumer emits nothing).
    pub fn on_manual_start(&mut self) {
        self.blocked = false;
    }

    pub fn poll(&mut self, now: Instant) -> Option<Command> {
        if self.consumer_active {
            if self.session_ready && !self.streaming && !self.start_sent && !self.blocked {
                self.start_sent = true;
                self.stop_sent = false;
                return Some(Command::Start);
            }
        } else if (self.streaming || self.start_sent)
            && !self.stop_sent
            && self.stop_at.is_some_and(|at| now >= at)
        {
            self.stop_at = None;
            self.stop_sent = true;
            return Some(Command::Stop);
        }
        None
    }

    pub fn consumer_active(&self) -> bool {
        self.consumer_active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: Duration = Duration::from_secs(10);

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn ready() -> (OnDemand, Instant) {
        let mut m = OnDemand::new(G);
        m.on_session(true);
        (m, Instant::now())
    }

    #[test]
    fn usage_starts_immediately() {
        let (mut m, t) = ready();
        assert_eq!(m.poll(t), None);
        m.on_usage(1, t);
        assert!(m.consumer_active());
        assert_eq!(m.poll(t), Some(Command::Start));
        assert_eq!(m.poll(t), None);
    }

    #[test]
    fn stop_after_grace() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), Some(Command::Start));
        m.on_phone_started();
        m.on_usage(0, t);
        assert_eq!(m.poll(t + Duration::from_millis(9900)), None);
        assert_eq!(m.poll(t + s(10)), Some(Command::Stop));
        assert_eq!(m.poll(t + s(11)), None);
    }

    #[test]
    fn flapping_sends_single_start() {
        let (mut m, t) = ready();
        let mut cmds = vec![];
        for (i, c) in [1, 0, 1, 0, 1].iter().enumerate() {
            let now = t + s(i as u64 * 5);
            m.on_usage(*c, now);
            let c = m.poll(now);
            if c == Some(Command::Start) {
                m.on_phone_started();
            }
            cmds.extend(c);
        }
        cmds.extend(m.poll(t + s(23)));
        assert_eq!(cmds, vec![Command::Start]);
    }

    #[test]
    fn reconnect_with_active_consumer_starts() {
        let mut m = OnDemand::new(G);
        let t = Instant::now();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), None);
        m.on_session(true);
        assert_eq!(m.poll(t), Some(Command::Start));
    }

    #[test]
    fn no_start_without_session() {
        let mut m = OnDemand::new(G);
        let t = Instant::now();
        m.on_usage(1, t);
        assert_eq!(m.poll(t + s(60)), None);
    }

    #[test]
    fn error_stop_blocks_until_next_usage() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), Some(Command::Start));
        m.on_phone_started();
        m.on_phone_stopped(false);
        assert_eq!(m.poll(t + s(1)), None);
        m.on_usage(0, t + s(2));
        m.on_usage(1, t + s(3));
        assert_eq!(m.poll(t + s(3)), Some(Command::Start));
    }

    #[test]
    fn manual_start_unblocks() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_phone_stopped(false);
        assert_eq!(m.poll(t), None);
        m.on_manual_start();
        assert_eq!(m.poll(t), Some(Command::Start));
    }

    #[test]
    fn session_loss_then_ready_resends_start() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), Some(Command::Start));
        m.on_phone_started();
        m.on_session(false);
        assert!(m.consumer_active());
        assert_eq!(m.poll(t + s(1)), None);
        m.on_session(true);
        assert_eq!(m.poll(t + s(2)), Some(Command::Start));
    }

    #[test]
    fn no_repeat_start_while_waiting_for_started() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), Some(Command::Start));
        assert_eq!(m.poll(t + s(1)), None);
        assert_eq!(m.poll(t + s(2)), None);
    }

    #[test]
    fn requested_stop_with_active_consumer_restarts() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_phone_started();
        m.on_usage(0, t);
        assert_eq!(m.poll(t + s(10)), Some(Command::Stop));
        m.on_usage(1, t + s(10));
        assert_eq!(m.poll(t + s(10)), None);
        m.on_phone_stopped(true);
        assert_eq!(m.poll(t + s(11)), Some(Command::Start));
    }

    #[test]
    fn stop_while_start_pending_and_once_per_episode() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_usage(0, t + s(1));
        assert_eq!(m.poll(t + s(11)), Some(Command::Stop));
        assert_eq!(m.poll(t + s(30)), None);
    }

    #[test]
    fn unanswered_stop_then_reuse_stops_again() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_phone_started();
        m.on_usage(0, t);
        assert_eq!(m.poll(t + s(10)), Some(Command::Stop));
        m.on_usage(1, t + s(11));
        assert_eq!(m.poll(t + s(11)), None);
        m.on_usage(0, t + s(12));
        assert_eq!(m.poll(t + s(21)), None);
        assert_eq!(m.poll(t + s(22)), Some(Command::Stop));
    }

    #[test]
    fn manual_start_without_consumer_emits_nothing() {
        let (mut m, t) = ready();
        m.on_manual_start();
        assert_eq!(m.poll(t), None);
        assert_eq!(m.poll(t + s(60)), None);
    }

    #[test]
    fn session_loss_during_grace_then_reconnect_inactive_emits_nothing() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_phone_started();
        m.on_usage(0, t);
        m.on_session(false);
        m.on_session(true);
        assert_eq!(m.poll(t + s(30)), None);
    }

    #[test]
    fn leftover_stream_is_stopped_after_grace() {
        let (mut m, t) = ready();
        m.on_usage(0, t);
        m.on_phone_started();
        m.arm_idle_stop(t);
        assert_eq!(m.poll(t + s(9)), None);
        assert_eq!(m.poll(t + s(10)), Some(Command::Stop));
        // Re-arming after the stop went out does not send another.
        m.arm_idle_stop(t + s(10));
        assert_eq!(m.poll(t + s(30)), None);
    }

    #[test]
    fn arm_idle_stop_ignored_with_consumer_or_pending_stop() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        assert_eq!(m.poll(t), Some(Command::Start));
        m.on_phone_started();
        m.arm_idle_stop(t);
        assert_eq!(m.poll(t + s(60)), None);
        m.on_usage(0, t + s(60));
        m.arm_idle_stop(t + s(65)); // keeps the earlier deadline
        assert_eq!(m.poll(t + s(70)), Some(Command::Stop));
    }

    #[test]
    fn backwards_time_is_harmless() {
        let (mut m, t) = ready();
        m.on_usage(1, t + s(5));
        m.poll(t + s(5));
        m.on_phone_started();
        m.on_usage(0, t + s(5));
        assert_eq!(m.poll(t), None);
        assert_eq!(m.poll(t + s(15)), Some(Command::Stop));
    }

    #[test]
    fn stopped_requested_clears_stale_stop_deadline() {
        let (mut m, t) = ready();
        m.on_usage(1, t);
        m.poll(t);
        m.on_phone_started();
        m.on_usage(0, t);
        assert_eq!(m.poll(t + s(10)), Some(Command::Stop));
        m.on_phone_stopped(true);
        m.on_phone_started();
        assert_eq!(m.poll(t + s(100)), None);
    }
}
