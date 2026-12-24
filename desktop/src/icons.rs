use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Styled, Svg, px, rgb, svg};

pub struct Icons;

gpui_kit_assets::icon_assets!(
    ScreenIcons,
    [
        AudioLines,
        BookOpen,
        Check,
        ChevronDown,
        CircleQuestionMark,
        Download,
        FileX,
        KeyRound,
        ListChecks,
        Merge,
        Mic,
        MicOff,
        Monitor,
        Pencil,
        Plus,
        Radio,
        RotateCcw,
        Send,
        SlidersHorizontal,
        Square,
        Terminal,
        Trash,
        Undo2,
        UserRound,
        UserRoundPen,
        Users,
        Waypoints,
    ]
);

const ICONS: &[(&str, &[u8])] = &[
    (
        "icons/meetings.svg",
        include_bytes!("../assets/icons/file-text.svg"),
    ),
    (
        "icons/live.svg",
        include_bytes!("../assets/icons/circle-dot.svg"),
    ),
    (
        "icons/action-items.svg",
        include_bytes!("../assets/icons/square-check.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../assets/icons/search.svg"),
    ),
    (
        "icons/analytics.svg",
        include_bytes!("../assets/icons/chart-no-axes-column-increasing.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "icons/arrow-up-right.svg",
        include_bytes!("../assets/icons/arrow-up-right.svg"),
    ),
    (
        "icons/chevron-up.svg",
        include_bytes!("../assets/icons/chevron-up.svg"),
    ),
    (
        "icons/command.svg",
        include_bytes!("../assets/icons/command.svg"),
    ),
    ("icons/copy.svg", include_bytes!("../assets/icons/copy.svg")),
    (
        "icons/keyboard.svg",
        include_bytes!("../assets/icons/keyboard.svg"),
    ),
    ("meetings", include_bytes!("../assets/icons/file-text.svg")),
    ("live", include_bytes!("../assets/icons/circle-dot.svg")),
    (
        "action-items",
        include_bytes!("../assets/icons/square-check.svg"),
    ),
    ("search", include_bytes!("../assets/icons/search.svg")),
    (
        "analytics",
        include_bytes!("../assets/icons/chart-no-axes-column-increasing.svg"),
    ),
    ("settings", include_bytes!("../assets/icons/settings.svg")),
    (
        "switch",
        include_bytes!("../assets/icons/chevrons-up-down.svg"),
    ),
    (
        "chevron",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        "warning",
        include_bytes!("../assets/icons/triangle-alert.svg"),
    ),
];

/// Parley's named icons, then the gpui-component bundle (`icons/check.svg` and the other
/// paths its checkboxes, dialogs and selects load).
impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(*bytes))),
            None => match ScreenIcons.load(path)? {
                Some(bytes) => Ok(Some(bytes)),
                None => gpui_kit_assets::Assets.load(path),
            },
        }
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut names: Vec<SharedString> = ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| (*name).into())
            .collect();
        names.extend(gpui_kit_assets::Assets.list(path)?);
        names.extend(ScreenIcons.list(path)?);
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }
}

pub fn icon(path: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(rgb(color))
}
