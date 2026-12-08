use store::UtteranceContent;

use crate::{build_transcript, compute_talk_time, format_ms};

use super::utterance;

fn utterances() -> [UtteranceContent; 3] {
    [
        utterance("Alice", 2000, 4000, "second"),
        utterance("Bob", 0, 1000, "first"),
        utterance("Alice", 5000, 6000, "third word here"),
    ]
}

#[test]
fn format_ms_renders_mm_ss() {
    assert_eq!(format_ms(0), "00:00");
    assert_eq!(format_ms(65_000), "01:05");
    assert_eq!(format_ms(-1), "-1:-1");
    assert_eq!(format_ms(6_000_000), "100:00");
}

#[test]
fn build_transcript_sorts_by_start_ms_and_labels_speakers() {
    assert_eq!(
        build_transcript(&utterances()),
        "[00:00] Bob: first\n[00:02] Alice: second\n[00:05] Alice: third word here"
    );
}

#[test]
fn build_transcript_stamps_relative_to_the_first_utterance_not_epoch() {
    let origin = 1_788_190_209_302;
    assert_eq!(
        build_transcript(&[
            utterance("Joy", origin, origin + 900, "hey"),
            utterance("Ahmad", origin + 65_000, origin + 66_000, "hi"),
        ]),
        "[00:00] Joy: hey\n[01:05] Ahmad: hi"
    );
}

#[test]
fn build_transcript_of_no_utterances_is_empty() {
    assert_eq!(build_transcript(&[]), "");
}

#[test]
fn compute_talk_time_aggregates_ms_words_pct_per_speaker() {
    let stats = compute_talk_time(&utterances());
    assert_eq!(stats[0].display_name.as_deref(), Some("Alice"));
    assert_eq!(stats[0].ms, 3000);
    assert_eq!(stats[0].words, 4);
    assert_eq!(stats[1].display_name.as_deref(), Some("Bob"));
    assert_eq!(stats[1].ms, 1000);
    assert_eq!(stats[0].pct + stats[1].pct, 100);
}
