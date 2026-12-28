use crate::{Attendee, is_js_whitespace, js_trim, normalized_text};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAssignee {
    pub user_id: Option<String>,
    pub display_name: Option<String>,
}

pub fn split_assignee_names(raw: Option<&str>) -> Vec<String> {
    fn word_byte(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }

    let raw = raw.unwrap_or_default();
    let bytes = raw.as_bytes();
    let mut start = 0;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |piece: &str| {
        let piece = js_trim(piece);
        let piece = piece.strip_prefix('@').unwrap_or(piece);
        if !piece.is_empty() && seen.insert(piece.to_owned()) {
            out.push(piece.to_owned());
        }
    };
    let mut index = 0;
    while index < bytes.len() {
        let separator = if matches!(bytes[index], b',' | b'&' | b'/' | b';') {
            1
        } else if bytes
            .get(index..index + 3)
            .is_some_and(|word| word.eq_ignore_ascii_case(b"and"))
            && (index == 0 || !word_byte(bytes[index - 1]))
            && bytes.get(index + 3).is_none_or(|next| !word_byte(*next))
        {
            3
        } else {
            index += 1;
            continue;
        };
        push(&raw[start..index]);
        index += separator;
        start = index;
    }
    push(&raw[start..]);
    out
}

pub fn match_attendee(name: &str, attendees: &[Attendee]) -> ResolvedAssignee {
    fn norm(name: &str) -> String {
        let name = js_trim(name);
        let name = name.strip_prefix('@').unwrap_or(name);
        let normalized = normalized_text(name);
        if name.starts_with(is_js_whitespace) {
            format!(" {normalized}")
        } else {
            normalized
        }
    }

    let name_norm = norm(name);
    let names: Vec<_> = attendees
        .iter()
        .map(|a| (a, norm(a.display_name.as_deref().unwrap_or("null"))))
        .collect();
    let unique = |matches: &dyn Fn(&str) -> bool| {
        let hits: HashMap<_, _> = names
            .iter()
            .filter(|(_, dn)| matches(dn))
            .map(|(attendee, _)| (&attendee.user_id, *attendee))
            .collect();
        if hits.len() == 1 {
            hits.into_values().next()
        } else {
            None
        }
    };
    let hit = unique(&|dn| dn == name_norm)
        .or_else(|| {
            unique(&|dn| {
                dn.strip_prefix(&name_norm)
                    .is_some_and(|s| s.starts_with(' '))
            })
        })
        .or_else(|| {
            unique(&|dn| {
                name_norm
                    .strip_prefix(dn)
                    .is_some_and(|s| s.starts_with(' '))
            })
        });
    if let Some(a) = hit {
        ResolvedAssignee {
            user_id: a.user_id.clone(),
            display_name: a.display_name.clone(),
        }
    } else {
        let name = js_trim(name);
        ResolvedAssignee {
            user_id: None,
            display_name: Some(name.strip_prefix('@').unwrap_or(name).to_owned()),
        }
    }
}

pub(crate) fn assignee_key(id: Option<&str>, name: &str) -> String {
    id.map_or_else(|| format!("name:{}", name.to_lowercase()), str::to_owned)
}

pub fn resolve_assignees(raw: Option<&str>, attendees: &[Attendee]) -> Vec<ResolvedAssignee> {
    let mut seen = HashSet::new();
    split_assignee_names(raw)
        .iter()
        .map(|name| match_attendee(name, attendees))
        .filter(|a| {
            seen.insert(assignee_key(
                a.user_id.as_deref(),
                a.display_name.as_deref().unwrap_or_default(),
            ))
        })
        .collect()
}
