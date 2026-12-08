use std::borrow::Cow;

use serde_json::Value;

pub const DEFAULT_CHUNK_LIMIT: usize = 1900;

#[derive(Clone, Copy, Default)]
pub struct RenderMeta<'a> {
    pub channel_name: &'a str,
    pub date: &'a str,
}

pub fn group_action_items(action_items: &[Value]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(Option<&Value>, Vec<String>)> = Vec::new();
    for item in action_items {
        let assignee = item
            .get("assignee")
            .filter(|value| js_truthy(value) && value.as_str() != Some("Unassigned"));
        let task = js_property(item, "task");
        if let Some((_, tasks)) = groups
            .iter_mut()
            .find(|(key, _)| same_assignee(*key, assignee))
        {
            tasks.push(task);
        } else {
            groups.push((assignee, vec![task]));
        }
    }
    groups
        .into_iter()
        .map(|(key, tasks)| (key.map_or_else(|| "Unassigned".into(), js_string), tasks))
        .collect()
}

pub fn render_notes(notes: &Value, talktime: &[Value], meta: RenderMeta<'_>) -> String {
    let channel = if meta.channel_name.is_empty() {
        "meeting"
    } else {
        meta.channel_name
    };
    let date = meta.date;
    let title = &notes["title"];
    let mut lines = if js_truthy(title) {
        vec![
            format!("# 📝 {}", js_string(title)),
            format!("_#{channel} · {date}_"),
        ]
    } else {
        vec![format!("# 📝 Meeting Notes — {channel} ({date})")]
    };
    lines.extend([String::new(), "## TL;DR".into()]);
    let tldr = &notes["tldr"];
    lines.push(if js_truthy(tldr) {
        js_string(tldr)
    } else {
        "_No summary._".into()
    });

    let topics = items(&notes["topics"]);
    if !topics.is_empty() {
        lines.extend([String::new(), "## Topics".into()]);
        for topic in topics.iter() {
            lines.push(format!("**{}**", js_property(topic, "title")));
            lines.extend(
                items(&topic["points"])
                    .iter()
                    .map(|point| format!("- {}", js_string(point))),
            );
        }
    }

    for (field, heading) in [
        ("decisions", "## Decisions"),
        ("openQuestions", "## Open Questions"),
    ] {
        let entries = items(&notes[field]);
        if !entries.is_empty() {
            lines.extend([String::new(), heading.into()]);
            lines.extend(
                entries
                    .iter()
                    .map(|entry| format!("- {}", js_string(entry))),
            );
        }
    }

    lines.extend([String::new(), "## Action Items".into()]);
    let action_items = group_action_items(&items(&notes["actionItems"]));
    if action_items.is_empty() {
        lines.push("_None._".into());
    }
    for (who, tasks) in action_items {
        lines.push(format!("**{who}**"));
        lines.extend(tasks.iter().map(|task| format!("- [ ] {task}")));
    }

    if !talktime.is_empty() {
        lines.extend([String::new(), "## Talk Time".into()]);
        lines.extend(talktime.iter().map(|stat| {
            format!(
                "- {}: {}% ({} words)",
                js_property(stat, "displayName"),
                js_property(stat, "pct"),
                js_property(stat, "words"),
            )
        }));
    }
    lines.join("\n")
}

/// Packs lines into messages measured in UTF-16 units.
///
/// Panics if the limit is too small to hold a character in the input.
pub fn chunk(text: &str, limit: usize) -> Vec<String> {
    if utf16_len(text) <= limit {
        return vec![text.into()];
    }

    let mut parts = Vec::new();
    let mut current = String::new();
    let mut current_len = 0;
    let mut append = |segment: &str, len: usize| {
        if !current.is_empty() {
            if len < limit - current_len {
                current.push('\n');
                current_len += 1;
            } else {
                parts.push(std::mem::take(&mut current));
                current_len = 0;
            }
        }
        current.push_str(segment);
        current_len += len;
    };

    for mut line in text.split('\n') {
        let mut len = utf16_len(line);
        while len > limit {
            let (prefix, prefix_len) = utf16_prefix(line, limit);
            assert!(
                !prefix.is_empty(),
                "chunk limit is smaller than an input character"
            );
            append(prefix, prefix_len);
            line = &line[prefix.len()..];
            len -= prefix_len;
        }
        append(line, len);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn utf16_prefix(text: &str, limit: usize) -> (&str, usize) {
    let mut len = 0;
    for (offset, character) in text.char_indices() {
        if character.len_utf16() > limit - len {
            return (&text[..offset], len);
        }
        len += character.len_utf16();
    }
    (text, len)
}

fn items(value: &Value) -> Cow<'_, [Value]> {
    match value {
        Value::Array(items) => Cow::Borrowed(items),
        Value::String(text) => {
            Cow::Owned(text.chars().map(|c| Value::String(c.to_string())).collect())
        }
        _ => Cow::Borrowed(&[]),
    }
}

fn same_assignee(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        // JavaScript Map compares object and array keys by identity.
        (Some(left @ (Value::Array(_) | Value::Object(_))), Some(right)) => {
            std::ptr::eq(left, right)
        }
        (Some(Value::Number(left)), Some(Value::Number(right))) => left.as_f64() == right.as_f64(),
        _ => left == right,
    }
}

pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|n| n != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_property(value: &Value, key: &str) -> String {
    value.get(key).map_or_else(|| "undefined".into(), js_string)
}

pub(crate) fn js_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(value) => ryu_js::Buffer::new()
            .format(value.as_f64().expect("JSON number"))
            .into(),
        Value::Bool(_) | Value::Null => value.to_string(),
    }
}
