use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const STALL: Duration = Duration::from_secs(5);
const WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_HEALS: usize = 3;

#[derive(Default)]
pub struct Speech {
    waiting_since: Option<Instant>,
    last_decoded_audio: Option<Instant>,
}

impl Speech {
    pub fn report(&mut self, speaking: bool, now: Instant) {
        if !speaking {
            self.waiting_since = None;
        } else if self
            .time_since_decoded_audio(now)
            .is_none_or(|age| age >= STALL)
        {
            self.waiting_since.get_or_insert(now);
        }
    }

    pub fn received_audio(&mut self, now: Instant) {
        self.last_decoded_audio = Some(now);
        // Speaking updates announce an SSRC and do not reliably mark the end of a turn.
        self.waiting_since = None;
    }

    pub fn time_since_decoded_audio(&self, now: Instant) -> Option<Duration> {
        self.last_decoded_audio.map(|last| now - last)
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.waiting_since.is_some_and(|since| now - since >= STALL)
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
    fn waits_five_seconds_for_a_report_without_decoded_audio() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut speech = Speech::default();
        assert!(!speech.stalled(after(5000)));

        speech.report(true, start);
        speech.report(true, after(4000));
        assert!(!speech.stalled(after(4999)));
        assert!(speech.stalled(after(5000)));

        speech.report(false, after(5001));
        assert!(!speech.stalled(after(11000)));
    }

    #[test]
    fn decoded_audio_clears_the_stall_and_ignores_a_late_speaking_report() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut speech = Speech::default();

        speech.report(true, start);
        speech.received_audio(after(1000));
        assert!(!speech.stalled(after(6000)));

        speech.received_audio(after(7000));
        speech.report(true, after(8000));
        assert!(!speech.stalled(after(13000)));
        assert_eq!(
            speech.time_since_decoded_audio(after(13000)),
            Some(Duration::from_secs(6))
        );

        speech.report(true, after(14000));
        assert!(!speech.stalled(after(18999)));
        assert!(speech.stalled(after(19000)));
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
