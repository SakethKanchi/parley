use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const STALL: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_HEALS: usize = 3;

#[derive(Default)]
pub struct Speech(Option<Instant>);

impl Speech {
    pub fn report(&mut self, speaking: bool, now: Instant) {
        if speaking {
            self.0.get_or_insert(now);
        } else {
            self.0 = None;
        }
    }

    pub fn received_audio(&mut self, silence: bool, now: Instant) {
        if silence {
            self.0 = None;
        } else if let Some(since) = &mut self.0 {
            *since = now;
        }
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.0.is_some_and(|since| now - since >= STALL)
    }
}

#[derive(Default)]
pub struct HealLimit(VecDeque<Instant>);

impl HealLimit {
    fn expire(&mut self, now: Instant) {
        while self.0.front().is_some_and(|&then| now - then >= WINDOW) {
            self.0.pop_front();
        }
    }

    pub fn is_empty(&mut self, now: Instant) -> bool {
        self.expire(now);
        self.0.is_empty()
    }

    pub fn take(&mut self, now: Instant) -> bool {
        self.expire(now);
        if self.0.len() >= MAX_HEALS {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_five_seconds_after_report_or_last_audio() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut speech = Speech::default();
        assert!(!speech.stalled(after(5000)));

        speech.report(true, start);
        speech.report(true, after(4000));
        assert!(!speech.stalled(after(4999)));
        assert!(speech.stalled(after(5000)));

        speech.received_audio(false, after(5000));
        assert!(!speech.stalled(after(9999)));
        assert!(speech.stalled(after(10000)));

        speech.report(false, after(10001));
        assert!(!speech.stalled(after(16000)));
        speech.report(true, after(17000));
        speech.received_audio(true, after(18000));
        assert!(!speech.stalled(after(23000)));
    }

    #[test]
    fn limits_heals_across_a_rolling_window() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut limit = HealLimit::default();
        assert!(limit.take(start));
        assert!(limit.take(after(1)));
        assert!(limit.take(after(2)));
        assert!(!limit.take(after(299)));
        assert!(limit.take(after(300)));
        assert!(!limit.take(after(300)));
        assert!(limit.take(after(301)));
    }
}
