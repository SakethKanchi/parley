use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Command {
    pub name: &'static str,
    pub category: &'static str,
    pub admin: bool,
    pub args: Option<&'static str>,
    pub summary: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<&'static str>,
}

pub const COMMAND_CATALOG: &[Command] = &[
    Command {
        name: "join",
        category: "Recording",
        admin: false,
        args: None,
        summary: "Join your current voice channel and start recording.",
        detail: Some(
            "Parley joins the voice channel you are in and begins capturing a separate audio track per speaker. Its nickname shows [REC] while recording.",
        ),
    },
    Command {
        name: "leave",
        category: "Recording",
        admin: false,
        args: None,
        summary: "Stop recording, transcribe, and post the notes.",
        detail: Some(
            "Ends the meeting, transcribes every track locally, and posts the structured notes to the configured channel or a thread.",
        ),
    },
    Command {
        name: "status",
        category: "Recording",
        admin: false,
        args: None,
        summary: "Show whether the bot is recording, plus recent meetings.",
        detail: None,
    },
    Command {
        name: "summary",
        category: "Notes",
        admin: false,
        args: Some("[meeting]"),
        summary: "Show the notes for a meeting (defaults to the most recent).",
        detail: Some(
            "Posts the TL;DR, topics, decisions, open questions, action items and talk-time for a meeting, only visible to you.",
        ),
    },
    Command {
        name: "post",
        category: "Notes",
        admin: false,
        args: Some("[meeting]"),
        summary: "Post a meeting summary publicly in this channel.",
        detail: Some(
            "Like /summary but posts the notes visibly (in a thread if threads are enabled) so the whole channel can see them.",
        ),
    },
    Command {
        name: "history",
        category: "Notes",
        admin: false,
        args: None,
        summary: "List recent meetings with their status.",
        detail: None,
    },
    Command {
        name: "raw",
        category: "Notes",
        admin: false,
        args: Some("[meeting]"),
        summary: "Dump raw meeting data: metadata, attendees, utterances, summary.",
        detail: Some("A JSON dump for debugging or exporting a meeting."),
    },
    Command {
        name: "search",
        category: "Notes",
        admin: false,
        args: Some("<keyword>"),
        summary: "Full-text search across every past meeting transcript.",
        detail: None,
    },
    Command {
        name: "setup",
        category: "Configuration",
        admin: true,
        args: Some(
            "[provider] [model] [fallback_provider] [fallback_model] [stt_provider] [stt_model] [whisper_model] [notes_channel] [thread] [autojoin] [language] [summary_language]",
        ),
        summary: "Configure the bot for this server (admin only).",
        detail: Some(
            "Set the summarizer provider/model, an optional fallback summarizer used only when the primary fails (set fallback_provider to \"none\" to disable), the speech-to-text provider (local sidecar or OpenAI) and model, notes channel, threading, auto-join, and languages. You can also do all of this from this dashboard under Settings.",
        ),
    },
];
