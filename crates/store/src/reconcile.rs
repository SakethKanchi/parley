use crate::{Result, Store};
use serde::Serialize;
use std::{fs, path::Path};

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileResult {
    pub orphan_meetings: usize,
    pub swept_dirs: usize,
}

pub fn reconcile_on_boot(store: &Store, audio_root: &Path) -> Result<ReconcileResult> {
    let mut result = ReconcileResult::default();
    for meeting in store.find_orphaned_meetings()? {
        store.set_meeting_status(meeting.id, "transcription_failed", None)?;
        result.orphan_meetings += 1;
        eprintln!(
            "[reconcile] meeting {} was mid-pipeline at last shutdown → transcription_failed (retry from the dashboard).",
            meeting.id
        );
    }
    let Ok(entries) = fs::read_dir(audio_root) else {
        return Ok(result);
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = directory_id(name) else {
            continue;
        };
        let keep = store.get_meeting(id)?.is_some_and(|meeting| {
            matches!(
                meeting.status.as_str(),
                "recording" | "processing" | "transcription_failed" | "summary_failed"
            )
        });
        if !keep {
            let path = entry.path();
            match fs::remove_dir_all(&path) {
                Ok(()) => result.swept_dirs += 1,
                Err(error) => eprintln!("[reconcile] could not remove {}: {error}", path.display()),
            }
        }
    }
    if result.swept_dirs > 0 {
        println!(
            "[reconcile] swept {} orphaned audio dir(s).",
            result.swept_dirs
        );
    }
    Ok(result)
}

fn directory_id(name: &str) -> Option<i64> {
    let name = crate::js_trim(name);
    if name.is_empty() {
        return Some(0);
    }
    for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
        if let Some(digits) = name.to_ascii_lowercase().strip_prefix(prefix) {
            return i64::from_str_radix(digits, radix).ok();
        }
    }
    let number: f64 = name.parse().ok()?;
    (number.is_finite() && number.fract() == 0.0).then_some(number as i64)
}
