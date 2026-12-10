use std::collections::HashMap;

use serde::Serialize;
use store::{UtteranceContent, javascript::is_js_whitespace};

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkTime {
    pub display_name: Option<String>,
    pub ms: i64,
    pub words: usize,
    pub pct: u32,
}

pub fn format_ms(ms: i64) -> String {
    let total = ms.div_euclid(1000);
    format!("{:0>2}:{:0>2}", total.div_euclid(60), total % 60)
}

pub fn build_transcript(utterances: &[UtteranceContent]) -> String {
    let mut sorted: Vec<_> = utterances.iter().collect();
    sorted.sort_by_key(|u| u.start_ms.unwrap_or_default());
    let Some(first) = sorted.first() else {
        return String::new();
    };
    let origin = first.start_ms.unwrap_or_default();
    sorted
        .into_iter()
        .map(|u| {
            let time = format_ms(u.start_ms.unwrap_or_default().saturating_sub(origin));
            let name = u.display_name.as_deref().unwrap_or("null");
            let text = u.text.as_deref().unwrap_or("null");
            format!("[{time}] {name}: {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn compute_talk_time(utterances: &[UtteranceContent]) -> Vec<TalkTime> {
    let mut by_name = HashMap::new();
    let mut stats: Vec<TalkTime> = Vec::new();
    for u in utterances {
        let index = *by_name.entry(u.display_name.as_deref()).or_insert_with(|| {
            stats.push(TalkTime {
                display_name: u.display_name.clone(),
                ms: 0,
                words: 0,
                pct: 0,
            });
            stats.len() - 1
        });
        let (start, end) = (u.start_ms.unwrap_or_default(), u.end_ms.unwrap_or_default());
        let duration = end.saturating_sub(start).max(0);
        stats[index].ms = stats[index].ms.saturating_add(duration);
        stats[index].words += u
            .text
            .as_deref()
            .unwrap_or_default()
            .split(is_js_whitespace)
            .filter(|word| !word.is_empty())
            .count();
    }
    let total = stats.iter().map(|s| s.ms as f64).sum::<f64>().max(1.0);
    for speaker in &mut stats {
        speaker.pct = (speaker.ms as f64 / total * 100.0).round() as u32;
    }
    stats.sort_by_key(|s| std::cmp::Reverse(s.ms));
    stats
}
