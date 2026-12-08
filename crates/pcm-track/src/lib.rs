//! Parley's recorded-track format, shared by `voice-capture` (writes tracks)
//! and `pipeline` (reads them). Node uses the same format (`src/voice/audio.js`),
//! so either runtime can retry a meeting the other one recorded.

use std::path::PathBuf;

/// Tracks are raw PCM: signed 16-bit little-endian, 16 kHz, mono.
pub const SAMPLE_RATE: u32 = 16_000;
pub const CHANNELS: u16 = 1;
pub const BITS_PER_SAMPLE: u16 = 16;
pub const BLOCK_ALIGN: u16 = CHANNELS * BITS_PER_SAMPLE / 8;
pub const BYTE_RATE: u32 = SAMPLE_RATE * BLOCK_ALIGN as u32;

/// A finished speaking turn, recorded as raw PCM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub user_id: u64,
    pub display_name: String,
    pub start_ms: u64,
    pub pcm_path: PathBuf,
}

/// A track's file name inside `audio/<meetingId>/`: `<userId>_<startMs>.pcm`.
pub fn pcm_name(user_id: &str, start_ms: u64) -> String {
    format!("{user_id}_{start_ms}.pcm")
}

#[derive(Debug, PartialEq, Eq)]
pub struct PcmName {
    pub user_id: String,
    pub start_ms: u64,
}

/// Splits at the last `_`, as Node does. Returns `None` for a name Parley never
/// writes (no `_`, or a start that is not a whole number), where Node would
/// produce a `NaN` start.
pub fn parse_pcm_name(name: &str) -> Option<PcmName> {
    let base = name.strip_suffix(".pcm").unwrap_or(name);
    let (user_id, start) = base.rsplit_once('_')?;
    Some(PcmName {
        user_id: user_id.to_owned(),
        start_ms: start.parse().ok()?,
    })
}

/// Duration of a track from its size in bytes.
pub fn duration_ms(bytes: u64) -> f64 {
    bytes as f64 / f64::from(BYTE_RATE) * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of test/audio.test.js "pcmName + parsePcmName roundtrip".
    #[test]
    fn pcm_name_parse_pcm_name_roundtrip() {
        let name = pcm_name("123", 4567);
        assert_eq!(name, "123_4567.pcm");
        assert_eq!(
            parse_pcm_name(&name),
            Some(PcmName {
                user_id: "123".into(),
                start_ms: 4567
            })
        );
    }

    #[test]
    fn parses_the_committed_capture_fixture_name() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../test/fixtures/capture-spike"
        );
        let names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".pcm"))
            .collect();
        assert_eq!(names, ["123456789012345678_1796688000123.pcm"]);
        let parsed = parse_pcm_name(&names[0]).unwrap();
        assert_eq!(parsed.user_id, "123456789012345678");
        assert_eq!(parsed.start_ms, 1_796_688_000_123);
        assert_eq!(pcm_name(&parsed.user_id, parsed.start_ms), names[0]);
    }

    #[test]
    fn splits_at_the_last_underscore_and_rejects_foreign_names() {
        assert_eq!(parse_pcm_name("a_b_42.pcm").unwrap().user_id, "a_b");
        assert_eq!(parse_pcm_name("nounderscore.pcm"), None);
        assert_eq!(parse_pcm_name("123_abc.pcm"), None);
    }

    #[test]
    fn duration_follows_the_byte_rate() {
        assert_eq!(BYTE_RATE, 32_000);
        assert_eq!(duration_ms(32_000), 1000.0);
        assert_eq!(duration_ms(0), 0.0);
    }
}
