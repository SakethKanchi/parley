use super::*;

#[test]
fn tape_counter_uses_hours_only_when_needed() {
    assert_eq!(clock(-1), "00:00");
    assert_eq!(clock(61), "01:01");
    assert_eq!(clock(3661), "1:01:01");
}

#[test]
fn notes_begin_after_transcription_finishes_even_if_incomplete() {
    assert_eq!(processing_step(None), "Transcribing");
    assert_eq!(processing_step(Some(0)), "Writing notes");
    assert_eq!(processing_step(Some(1)), "Writing notes");
}
