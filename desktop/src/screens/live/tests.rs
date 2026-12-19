use super::*;

#[test]
fn tape_counter_uses_hours_only_when_needed() {
    assert_eq!(offset(-1_000), "00:00");
    assert_eq!(offset(61_000), "01:01");
    assert_eq!(offset(3_661_000), "1:01:01");
}

#[test]
fn notes_begin_after_transcription_finishes_even_if_incomplete() {
    assert_eq!(processing_step(None), "Transcribing");
    assert_eq!(processing_step(Some(0)), "Writing notes");
    assert_eq!(processing_step(Some(1)), "Writing notes");
}
