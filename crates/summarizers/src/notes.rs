use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub channel_name: String,
    pub date: String,
    pub attendees: Vec<String>,
    pub summary_language: Option<String>,
    pub summary_prompt: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Notes {
    pub title: String,
    pub tldr: String,
    pub topics: Vec<Value>,
    pub decisions: Vec<Value>,
    pub open_questions: Vec<Value>,
    pub action_items: Vec<Value>,
}

pub fn empty_notes() -> Notes {
    Notes::default()
}

pub fn normalize_notes(obj: &Value) -> Notes {
    let array = |key: &str| obj[key].as_array().cloned().unwrap_or_default();
    Notes {
        title: trim_js(obj["title"].as_str().unwrap_or_default()).into(),
        tldr: obj["tldr"].as_str().unwrap_or_default().into(),
        topics: array("topics"),
        decisions: array("decisions"),
        open_questions: array("openQuestions"),
        action_items: array("actionItems"),
    }
}

pub fn parse_gemini_notes(raw: &str) -> Notes {
    static FENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)```(?:json)?(.*?)```").unwrap());
    let candidate = FENCE
        .captures(raw)
        .and_then(|m| m.get(1))
        .map_or(raw, |m| m.as_str());
    let parse = |input: &str| {
        serde_json::from_str::<Value>(input)
            .ok()
            .filter(|v| !v.is_null())
    };
    let value = parse(trim_js(candidate)).or_else(|| {
        let start = candidate.find('{')?;
        let end = candidate.rfind('}')?;
        parse(candidate.get(start..=end)?)
    });
    match value {
        Some(value) => normalize_notes(&value),
        None => Notes {
            tldr: trim_js(raw).into(),
            ..empty_notes()
        },
    }
}

pub(crate) fn trim_js(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

pub(crate) fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{feff}'
}

pub const SUMMARY_PROMPT: &str = r#"You are a meeting-notes assistant. Read the speaker-labeled transcript and return ONLY a JSON object (no prose, no markdown fences) with this exact shape:
{
  "title": "3-8 word title naming the meeting's main subject",
  "tldr": "2-4 sentence overview",
  "topics": [{"title": "string", "points": ["string"]}],
  "decisions": ["string"],
  "openQuestions": ["string"],
  "actionItems": [{"assignee": "speaker display name or null", "task": "string"}]
}
Rules:
- The title names what the meeting was about (e.g. "Onboarding launch plan and QA owners"), never the date, channel, or the words "meeting" or "sync".
- Assign each action item to the speaker responsible using their display name; use null only if truly unassigned.
- Use the speaker names exactly as they appear in the transcript.
- Coverage scales with the meeting: every distinct subject discussed is its own topic. Do not collapse a long meeting into 2–3 topics. A later or shorter thread is still a topic.
- Points name people, tools, numbers, and decisions; "discussed X" is not a point.
- Density belongs in topics, decisions, openQuestions, and actionItems — not the tldr (2–4 sentences).
- If the transcript is short or unclear, still return the JSON with best-effort empty arrays."#;

pub fn summary_prompt(meta: &Meta) -> &str {
    meta.summary_prompt.as_deref().unwrap_or(SUMMARY_PROMPT)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
}

pub const LANGUAGES: &[Language] = &[
    Language {
        code: "de",
        name: "German",
    },
    Language {
        code: "en",
        name: "English",
    },
    Language {
        code: "es",
        name: "Spanish",
    },
    Language {
        code: "fr",
        name: "French",
    },
    Language {
        code: "it",
        name: "Italian",
    },
    Language {
        code: "pt",
        name: "Portuguese",
    },
    Language {
        code: "nl",
        name: "Dutch",
    },
    Language {
        code: "ru",
        name: "Russian",
    },
    Language {
        code: "ja",
        name: "Japanese",
    },
    Language {
        code: "zh",
        name: "Chinese",
    },
];

const fn language_codes(extra: &'static str) -> [&'static str; LANGUAGES.len() + 1] {
    let mut codes = [extra; LANGUAGES.len() + 1];
    let mut i = 0;
    while i < LANGUAGES.len() {
        codes[i] = LANGUAGES[i].code;
        i += 1;
    }
    codes
}

pub const LANGUAGE_CODES: &[&str] = &language_codes("auto");
pub const SUMMARY_LANGUAGE_VALUES: &[&str] = &language_codes("match");

pub fn resolve_summary_language<'a>(
    summary_language: Option<&'a str>,
    language: Option<&'a str>,
) -> &'a str {
    match summary_language {
        Some("match") => language.filter(|lang| !lang.is_empty()).unwrap_or("auto"),
        None | Some("") => "en",
        Some(code) => code,
    }
}

pub fn summary_language_instruction(effective: Option<&str>) -> String {
    match effective {
        None | Some("" | "auto") => {
            "\n\nWrite the entire summary in the same language as the transcript.".into()
        }
        Some(code) => LANGUAGES
            .iter()
            .find(|lang| lang.code == code)
            .map_or_else(String::new, |lang| {
                format!("\n\nWrite the entire summary in {}.", lang.name)
            }),
    }
}

pub(crate) fn build_summary_prompt(transcript: &str, meta: &Meta, include_meeting: bool) -> String {
    let prompt = summary_prompt(meta);
    let language = summary_language_instruction(meta.summary_language.as_deref());
    let meeting = if include_meeting {
        format!("Meeting: {} on {}\n", meta.channel_name, meta.date)
    } else {
        String::new()
    };
    let attendees = meta.attendees.join(", ");
    format!("{prompt}{language}\n\n{meeting}Attendees: {attendees}\n\nTranscript:\n{transcript}")
}

pub fn build_ask_prompt(question: &str, transcript: &str, meta: &Meta) -> String {
    let date = if meta.date.is_empty() {
        String::new()
    } else {
        format!("on {}", meta.date)
    };
    let attendees = meta.attendees.join(", ");
    format!(
        "Answer the question using ONLY the meeting transcript below. If the transcript does not contain the answer, say so plainly. Be concise.\n\nMeeting: {} {date}\nAttendees: {attendees}\n\nTranscript:\n{transcript}\n\nQuestion: {question}",
        meta.channel_name
    )
}
