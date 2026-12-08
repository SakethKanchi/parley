use std::time::{Duration, Instant};

pub fn pcm_name(user_id: u64, start_ms: u128) -> String {
    format!("{user_id}_{start_ms}.pcm")
}

pub fn turn_ended(last_voice: Instant, now: Instant) -> bool {
    now - last_voice >= Duration::from_secs(1)
}

// 31-tap Hann-windowed low-pass at 6.8 kHz before decimating by three.
const FIR: [f32; 31] = [
    0.000144145,
    -0.000090444,
    -0.001730204,
    -0.003694072,
    -0.002304149,
    0.004911893,
    0.014057094,
    0.014782723,
    -0.001421916,
    -0.029_668_81,
    -0.047822731,
    -0.027_623_9,
    0.044_105_85,
    0.149_734_97,
    0.244_968_9,
    0.283_301_26,
    0.244_968_9,
    0.149_734_97,
    0.044_105_85,
    -0.027_623_9,
    -0.047822731,
    -0.029_668_81,
    -0.001421916,
    0.014782723,
    0.014057094,
    0.004911893,
    -0.002304149,
    -0.003694072,
    -0.001730204,
    -0.000090444,
    0.000144145,
];
const HISTORY: usize = FIR.len() - 1;

pub struct Pcm16k {
    samples: Vec<f32>,
}

impl Default for Pcm16k {
    fn default() -> Self {
        Self {
            samples: vec![0.0; HISTORY],
        }
    }
}

impl Pcm16k {
    pub fn convert(&mut self, stereo: &[i16]) -> Vec<u8> {
        self.samples.extend(
            stereo
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[left, right]| (f32::from(left) + f32::from(right)) * 0.5),
        );
        let bytes = self
            .samples
            .windows(FIR.len())
            .skip(2)
            .step_by(3)
            .flat_map(|window| {
                let sample = window.iter().zip(FIR).map(|(x, h)| x * h).sum::<f32>();
                (sample.round() as i16).to_le_bytes()
            })
            .collect::<Vec<_>>();
        let consumed = bytes.len() / 2 * 3;
        self.samples.copy_within(consumed.., 0);
        self.samples.truncate(self.samples.len() - consumed);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_turn_at_one_second_of_silence() {
        let start = Instant::now();
        let mut last_voice = start;
        for ms in (20..2000).step_by(20) {
            let now = start + Duration::from_millis(ms);
            assert!(!turn_ended(last_voice, now));
            last_voice = now;
        }
        assert!(!turn_ended(
            last_voice,
            last_voice + Duration::from_millis(999)
        ));
        assert!(turn_ended(last_voice, last_voice + Duration::from_secs(1)));
    }

    #[test]
    fn downmixes_and_resamples_a_known_tone_without_frame_boundaries() {
        let input = (0..4800)
            .flat_map(|n| {
                let wave = (n as f32 * std::f32::consts::TAU / 48.0).sin();
                [(wave * 12000.0) as i16, (wave * 4000.0) as i16]
            })
            .collect::<Vec<_>>();
        let pcm = Pcm16k::default().convert(&input);
        assert_eq!(pcm.len(), 3200);
        let mut framed = Pcm16k::default();
        let split_pcm = input
            .chunks(958)
            .flat_map(|frame| framed.convert(frame))
            .collect::<Vec<_>>();
        assert_eq!(pcm, split_pcm);

        for (n, &sample) in pcm.as_chunks::<2>().0.iter().enumerate().skip(10) {
            let actual = i16::from_le_bytes(sample);
            let phase = (n as f32 - 13.0 / 3.0) * std::f32::consts::TAU / 16.0;
            assert!((f32::from(actual) - phase.sin() * 8000.0).abs() < 40.0);
        }
    }

    #[test]
    fn matches_the_pcm_fixture_read_by_node() {
        let input = [12000, -4000].repeat(960);
        let bytes = Pcm16k::default().convert(&input);
        let name = pcm_name(123456789012345678, 1796688000123);
        assert_eq!(
            bytes,
            include_bytes!(concat!(
                "../../../test/fixtures/capture-spike/",
                "123456789012345678_1796688000123.pcm"
            ))
        );
        assert_eq!(name, "123456789012345678_1796688000123.pcm");
    }
}
