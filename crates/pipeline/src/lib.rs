mod audio;
mod orchestrator;
mod retry;
mod summarize;
mod transcribe;

use std::{fmt, io};

pub use audio::{convert_pcm_to_wav, pcm_duration_ms, wav_header};
pub use orchestrator::{
    Delivery, ProcessOptions, ProcessResult, SavedSummary, process_meeting,
    summarize_saved_transcript,
};
pub use pcm_track::Track;
pub use retry::{
    RETRYABLE_STATUSES, RetryAction, RetryOptions, RetryPlan, RetryResult, retry_meeting,
    retry_plan,
};
pub use summarize::{TalkTime, build_transcript, compute_talk_time, format_ms};
pub use transcribe::{TrackFailure, Transcription, transcribe_tracks};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub user_message: Option<String>,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            user_message: None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::new(error.to_string())
    }
}

fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{feff}'
}

#[cfg(test)]
mod tests;
