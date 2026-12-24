#[cfg(test)]
mod tests;

use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{App, Global};
use serde_json::{Value, json};
use tokio::{runtime::Handle, sync::watch};

use crate::theme::{self, ThemeChoice};

const FILE_NAME: &str = "desktop-ui.json";
const SAVE_DELAY: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Preferences {
    pub theme: ThemeChoice,
    pub meetings_width: f32,
    pub notes_width: f32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            meetings_width: theme::MEETINGS_PANE_DEFAULT,
            notes_width: theme::NOTES_PANE_DEFAULT,
        }
    }
}

impl Preferences {
    pub fn read(data_dir: &Path) -> Self {
        Self::load(&data_dir.join(FILE_NAME))
    }

    fn load(path: &Path) -> Self {
        let parse = || {
            let value: Value = serde_json::from_reader(File::open(path).ok()?.take(4096)).ok()?;
            let width = |field| {
                let width = value.get(field)?.as_f64()? as f32;
                width.is_finite().then_some(width)
            };
            Some(Self {
                theme: ThemeChoice::parse(value.get("theme")?.as_str()?)?,
                meetings_width: width("meetings_width")?,
                notes_width: width("notes_width")?,
            })
        };
        parse().unwrap_or_default()
    }

    fn save(self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let temp = path.with_extension("tmp");
        let file = File::create(&temp)?;
        serde_json::to_writer(
            &file,
            &json!({
                "theme": self.theme.slug(),
                "meetings_width": self.meetings_width,
                "notes_width": self.notes_width,
            }),
        )?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(temp, path)
    }
}

pub(crate) struct UiPreferences {
    current: Preferences,
    writer: watch::Sender<Preferences>,
}

impl Global for UiPreferences {}

impl UiPreferences {
    pub fn install(initial: Preferences, data_dir: &Path, tokio: &Handle, cx: &mut App) {
        if cx.has_global::<Self>() {
            return;
        }
        let file = Arc::new(Mutex::new(PreferenceFile {
            path: data_dir.join(FILE_NAME),
            saved: initial,
            quitting: false,
        }));
        let (writer, reader) = watch::channel(initial);
        tokio.spawn(save_changes(file.clone(), reader));
        cx.on_app_quit(move |cx| {
            let current = Self::get(cx);
            let file = file.clone();
            // The main quit handler can shut down Tokio before this handler runs.
            cx.background_executor().spawn(async move {
                file.lock().unwrap().write(current, true);
            })
        })
        .detach();
        cx.set_global(Self {
            current: initial,
            writer,
        });
    }

    pub fn get(cx: &App) -> Preferences {
        cx.try_global::<Self>()
            .map_or_else(Preferences::default, |prefs| prefs.current)
    }

    pub fn update(cx: &mut App, edit: impl FnOnce(&mut Preferences)) {
        let prefs = cx.global_mut::<Self>();
        let before = prefs.current;
        edit(&mut prefs.current);
        if before != prefs.current {
            prefs.writer.send_replace(prefs.current);
        }
    }
}

struct PreferenceFile {
    path: PathBuf,
    saved: Preferences,
    quitting: bool,
}

impl PreferenceFile {
    fn write(&mut self, prefs: Preferences, quitting: bool) {
        if self.quitting {
            return;
        }
        self.quitting = quitting;
        if prefs != self.saved {
            match prefs.save(&self.path) {
                Ok(()) => self.saved = prefs,
                Err(error) => eprintln!("Could not save desktop UI preferences: {error}"),
            }
        }
    }
}

async fn save_changes(file: Arc<Mutex<PreferenceFile>>, mut reader: watch::Receiver<Preferences>) {
    while reader.changed().await.is_ok() {
        while {
            tokio::time::sleep(SAVE_DELAY).await;
            reader.has_changed().unwrap_or(false)
        } {
            reader.borrow_and_update();
        }
        let prefs = *reader.borrow_and_update();
        let file = file.clone();
        let _ = tokio::task::spawn_blocking(move || file.lock().unwrap().write(prefs, false)).await;
    }
}
