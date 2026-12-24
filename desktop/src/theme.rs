use std::{borrow::Cow, cell::Cell, sync::LazyLock};

#[cfg(test)]
mod tests;

use gpui::{
    App, Div, FontFeatures, FontWeight, Hsla, ParentElement, Styled, WindowAppearance, div, px, rgb,
};
use gpui_component::ThemeMode;

pub(crate) struct Theme {
    pub ground: u32,
    pub rail: u32,
    pub surface: u32,
    pub hover: u32,
    pub selected: u32,
    pub rule: u32,
    pub control_edge: u32,
    pub paper: u32,
    pub secondary: u32,
    pub muted: u32,
    pub amber: u32,
    pub amber_fill: u32,
    pub active_chip_edge_opacity: f32,
    pub on_amber: u32,
    pub primary_hover: u32,
    pub primary_active: u32,
    pub record_red: u32,
    pub danger_hover: u32,
    pub danger_active: u32,
    pub selection_fill: u32,
    pub search_highlight: u32,
    pub pencil: [u32; 6],
    pub avatar: [u32; 6],
    pub on_avatar: u32,
    pub on_badge: u32,
}

impl Theme {
    const DARK: Self = {
        let surface = 0x1e1b18;
        let ink = 0xc8b495;
        let hover = mix(surface, ink, 6);
        let pencil = [0xd9776b, 0x7fa7a0, 0xa58fd0, 0xd2b25c, 0x8fb46a, 0x6f9fd8];
        let amber = 0xf0a640;
        Self {
            ground: 0x161412,
            rail: 0x110f0e,
            surface,
            hover,
            selected: hover,
            rule: mix(hover, ink, 9),
            control_edge: 0x786e63,
            paper: 0xefe9df,
            secondary: 0xb3aa9c,
            muted: 0x958c7f,
            amber,
            amber_fill: amber,
            active_chip_edge_opacity: 0.7,
            on_amber: 0x161412,
            primary_hover: 0xf3b45f,
            primary_active: 0xd99330,
            record_red: 0xe5484d,
            danger_hover: 0x3a2220,
            danger_active: 0x492727,
            selection_fill: mix(0x110f0e, amber, 35),
            search_highlight: mix(surface, amber, 25),
            pencil,
            avatar: pencil,
            on_avatar: 0x161412,
            on_badge: 0x161412,
        }
    };

    const LIGHT: Self = {
        let surface = 0xfcf8ef;
        let ink = 0x221e19;
        let tint = 0x5e3a13;
        let hover = mix(surface, tint, 7);
        let amber = 0x8a5200;
        Self {
            ground: 0xf6f1e7,
            rail: 0xeee7d9,
            surface,
            hover,
            selected: mix(surface, tint, 9),
            rule: mix(hover, tint, 11),
            control_edge: 0x786c5d,
            paper: ink,
            secondary: 0x514638,
            muted: 0x665949,
            amber,
            amber_fill: 0xf0a640,
            active_chip_edge_opacity: 1.,
            on_amber: ink,
            primary_hover: 0xf3b45f,
            primary_active: 0xd99330,
            record_red: 0xa92731,
            danger_hover: 0xf2dcd3,
            danger_active: 0xeaccc2,
            selection_fill: mix(0xeee7d9, amber, 25),
            search_highlight: mix(surface, amber, 25),
            pencil: [0x994538, 0x3f685e, 0x644b92, 0x765c13, 0x4c692a, 0x365d91],
            avatar: Self::DARK.avatar,
            on_avatar: ink,
            on_badge: surface,
        }
    };
}

const fn mix(base: u32, ink: u32, percent: u32) -> u32 {
    mix_channel(base, ink, percent, 16)
        | mix_channel(base, ink, percent, 8)
        | mix_channel(base, ink, percent, 0)
}

const fn mix_channel(base: u32, ink: u32, percent: u32, shift: u32) -> u32 {
    ((((base >> shift) & 255) * (100 - percent) + ((ink >> shift) & 255) * percent + 50) / 100)
        << shift
}

// The standalone startup-error window in main.rs has no preferences or component theme.
pub const GROUND: u32 = Theme::DARK.ground;
pub const PAPER: u32 = Theme::DARK.paper;
pub const SECONDARY: u32 = Theme::DARK.secondary;

thread_local! {
    // The parts builders are synchronous and run on the same UI thread as the component theme.
    static PALETTE: Cell<&'static Theme> = const { Cell::new(&Theme::DARK) };
}

pub(crate) fn active() -> &'static Theme {
    PALETTE.get()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeChoice {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Dark, Self::Light];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.slug() == value)
    }

    pub(crate) fn slug(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    fn mode(self, appearance: WindowAppearance) -> ThemeMode {
        match self {
            Self::System => appearance.into(),
            Self::Dark => ThemeMode::Dark,
            Self::Light => ThemeMode::Light,
        }
    }
}

pub const MARK: f32 = 3.;
pub const CONTROL: f32 = 6.;
pub const PANEL: f32 = 8.;
pub const SPACE_1: f32 = 4.;
pub const SPACE_2: f32 = 8.;
pub const SPACE_3: f32 = 12.;
pub const SPACE_4: f32 = 16.;
pub const SPACE_6: f32 = 24.;
pub const SPACE_8: f32 = 32.;
pub const RAIL_WIDTH: f32 = 232.;
pub const COMPACT_RAIL_WIDTH: f32 = 176.;
pub const CONTENT_MAX: f32 = 1536.;
pub const CONTENT_INSET: f32 = SPACE_6;
pub const SCROLL_GUTTER: f32 = SPACE_3;
pub const TOOLBAR_HEIGHT: f32 = 52.;
pub const TRAFFIC_LIGHT_CLEARANCE: f32 = 88.;
pub const BANNER_HEIGHT: f32 = 40.;
pub const BUTTON_HEIGHT: f32 = 32.;
pub const ACTION_ICON_SIZE: f32 = 16.;
pub const PALETTE_WIDTH: f32 = 560.;
pub const PALETTE_LIST_HEIGHT: f32 = 300.;
pub const SHORTCUTS_WIDTH: f32 = 680.;
pub const NAV_HEIGHT: f32 = 36.;
pub const SKELETON_ROW: f32 = 56.;
pub const COMPACT: f32 = 1024.;
pub const WIDE: f32 = 1200.;
pub(crate) const MEETINGS_SPLIT: f32 = 1040.;
pub(crate) const MEETINGS_PANE_MIN: f32 = 376.;
pub(crate) const MEETINGS_PANE_DEFAULT: f32 = 380.;
pub(crate) const MEETINGS_PANE_MAX: f32 = 540.;
pub(crate) const DETAIL_PANE_MIN: f32 = 620.;
pub(crate) const READING_SPLIT: f32 = 828.;
pub(crate) const NOTES_PANE_MIN: f32 = 410.;
pub(crate) const NOTES_PANE_DEFAULT: f32 = 440.;
pub(crate) const NOTES_PANE_MAX: f32 = 680.;
pub(crate) const TRANSCRIPT_PANE_MIN: f32 = 360.;
pub(crate) const PANE_KEY_STEP: f32 = SPACE_4;
pub(crate) const PANE_DIVIDER_WIDTH: f32 = 1.;
pub(crate) const NOTES_COLUMNS_MIN: f32 = 944.;
pub(crate) const COMPACT_MEETING_ACTION_COUNT_WIDTH: f32 = 40.;
pub(crate) const COMPACT_MEETING_DURATION_WIDTH: f32 = 44.;
pub(crate) const COMPACT_MEETING_TIME_WIDTH: f32 = 72.;
pub(crate) const COMPACT_ROW_TAG_MAX: f32 = 76.;
pub(crate) const COMPACT_MEETING_ATTENDEES_WIDTH: f32 = 84.;
pub(crate) const MEETING_ROW_HEIGHT: f32 = 64.;
pub const MEETING_RAIL_SHARE: f32 = 0.38;
pub const MEETING_RAIL_MIN: f32 = 340.;
pub const MEETING_RAIL_MAX: f32 = 480.;
pub const MEETING_NOTE_WIDTH: f32 = 600.;
pub const MEETING_COLUMN_GAP: f32 = 40.;
pub const TRANSCRIPT_WIDTH: f32 = 860.;
pub const SETTINGS_NAV_WIDTH: f32 = 200.;
pub const SETUP_CONTENT_WIDTH: f32 = 672.;
pub const SETTINGS_CONTENT_WIDTH: f32 = 720.;
pub const SETTINGS_CONTROL_SHARE: f32 = 0.48;
pub const SETTINGS_CONTROL_WIDTH: f32 = 320.;
pub const MIN_WINDOW_WIDTH: f32 = 900.;
pub const MIN_WINDOW_HEIGHT: f32 = 600.;
pub const ACTION_ASSIGNEE_WIDTH: f32 = 142.;
pub const ACTION_SOURCE_WIDTH: f32 = 180.;
pub const CHANNEL_CHIP_MAX: f32 = 212.;
pub const MEETING_CHANNEL_TAG_MAX: f32 = 140.;
pub const MEETING_ACTION_COUNT_WIDTH: f32 = 52.;
pub const MEETING_DURATION_WIDTH: f32 = 58.;
pub const MEETING_TIME_WIDTH: f32 = 96.;
pub const MEETING_ATTENDEES_WIDTH: f32 = 132.;
pub const STEM_LABEL_WIDTH: f32 = 220.;
pub const COMPACT_STEM_LABEL_WIDTH: f32 = 175.;
pub const TIMECODE_WIDTH: f32 = 56.;
pub const NEIGHBOR_LINK_MIN: f32 = 220.;
pub const TALK_SHARE_WIDTH: f32 = 96.;
pub const TALK_SHARE_HEIGHT: f32 = 6.;

pub const ANALYTICS_CHART_HEIGHT: f32 = 108.;
pub const COMPACT_ANALYTICS_CHART_HEIGHT: f32 = 88.;

pub(crate) fn analytics_column_width(index: usize, wide: bool) -> f32 {
    let widths = if wide {
        [92., 100., 132.]
    } else {
        [50., 65., 106.]
    };
    widths[index - 2]
}

pub const BODY_FONT: &str = "Barlow";
pub const LABEL_FONT: &str = "Barlow Condensed";

#[derive(Clone, Copy)]
pub struct Type {
    family: &'static str,
    size: f32,
    line: f32,
    weight: FontWeight,
    tabular: bool,
}

impl Type {
    const fn new(family: &'static str, size: f32, line: f32, weight: FontWeight) -> Self {
        Self {
            family,
            size,
            line,
            weight,
            tabular: false,
        }
    }

    const fn condensed(size: f32, line: f32) -> Self {
        Self::new(LABEL_FONT, size, line, FontWeight::SEMIBOLD)
    }

    const fn body(size: f32, line: f32) -> Self {
        Self::new(BODY_FONT, size, line, FontWeight::NORMAL)
    }

    const fn tabular(self) -> Self {
        Self {
            tabular: true,
            ..self
        }
    }

    pub fn style<E: Styled>(self, element: E) -> E {
        static TABULAR: LazyLock<FontFeatures> =
            LazyLock::new(|| FontFeatures(vec![("tnum".into(), 1)].into()));
        let element = element
            .font_family(self.family)
            .font_weight(self.weight)
            .text_size(px(self.size))
            .line_height(px(self.line));
        if self.tabular {
            element.font_features(TABULAR.clone())
        } else {
            element
        }
    }
}

pub const TOOLBAR_TITLE: Type = Type::condensed(22., 28.);
pub const COUNTER: Type = Type::condensed(44., 44.).tabular();
pub const HEADLINE: Type = Type::condensed(30., 36.);
pub const TITLE: Type = Type::condensed(18., 24.);
pub const TAB: Type = Type::condensed(17., 24.);
pub const SPEAKER: Type = Type::condensed(15., 20.);
pub const COLUMN_HEAD: Type = Type::condensed(13., 18.);
pub const READING: Type = Type::body(16., 26.);
pub const LEAD: Type = Type::body(15., 24.);
pub const BODY: Type = Type::body(14., 20.).tabular();
pub const META: Type = Type::body(13., 18.).tabular();
pub const CAPTION: Type = Type::body(12., 16.);

/// The Parley mark beside the name, as in the web dashboard's `icons::wordmark()`. The mark's
/// bars match the app icon, `crates/web-api/assets/icon.svg`.
pub fn wordmark() -> Div {
    let theme = active();
    let mark = div().relative().size(px(20.)).flex_shrink_0().children(
        [
            (1., 3., 11., theme.amber),
            (5., 8.5, 14., theme.pencil[1]),
            (1., 14., 8., theme.pencil[0]),
        ]
        .into_iter()
        .map(|(left, top, width, color)| {
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .h(px(3.))
                .rounded_full()
                .bg(rgb(color))
        }),
    );
    TOOLBAR_TITLE
        .style(div())
        .flex()
        .items_center()
        .gap(px(10.))
        .child(mark)
        .child("Parley")
}

pub fn panel() -> Div {
    div()
        .bg(rgb(active().surface))
        .border_1()
        .border_color(rgb(active().rule))
        .rounded(px(PANEL))
}

/// Installs the component theme before creating any windows. Call once after [`load_fonts`].
pub fn install_components(cx: &mut App) {
    gpui_component::init(cx);
    apply(ThemeChoice::System.mode(cx.window_appearance()), cx);
}

pub(crate) fn set_choice(choice: ThemeChoice, window: &gpui::Window, cx: &mut App) {
    let override_appearance = match choice {
        ThemeChoice::System => None,
        ThemeChoice::Dark => Some(WindowAppearance::Dark),
        ThemeChoice::Light => Some(WindowAppearance::Light),
    };
    cx.set_window_appearance(override_appearance);
    let appearance = if cfg!(target_os = "macos") {
        cx.window_appearance()
    } else {
        window.appearance()
    };
    sync(choice, appearance, cx);
}

pub(crate) fn sync(choice: ThemeChoice, appearance: WindowAppearance, cx: &mut App) {
    let mode = choice.mode(appearance);
    if gpui_component::Theme::global(cx).mode != mode {
        apply(mode, cx);
    }
}

fn apply(mode: ThemeMode, cx: &mut App) {
    let palette = if mode.is_dark() {
        &Theme::DARK
    } else {
        &Theme::LIGHT
    };
    PALETTE.set(palette);
    gpui_component::Theme::change(mode, None, cx);
    gpui_component::Theme::update(cx, |theme| {
        let color = |hex| -> Hsla { rgb(hex).into() };
        theme.font_family = BODY_FONT.into();
        theme.font_size = px(14.);
        theme.radius = px(CONTROL);
        theme.radius_lg = px(PANEL);
        theme.shadow = false;
        theme.notification.placement = gpui::Anchor::BottomRight;
        theme.background = color(palette.ground);
        theme.foreground = color(palette.paper);
        theme.border = color(palette.rule);
        theme.input = color(palette.control_edge);
        theme.ring = color(palette.amber);
        theme.caret = theme.ring;
        theme.primary = theme.ring;
        theme.primary_hover = if mode.is_dark() {
            color(palette.primary_hover)
        } else {
            theme.ring
        };
        theme.primary_active = if mode.is_dark() {
            color(palette.primary_active)
        } else {
            theme.ring
        };
        theme.primary_foreground = if mode.is_dark() {
            theme.background
        } else {
            color(palette.surface)
        };
        theme.secondary = color(palette.surface);
        theme.secondary_hover = color(palette.hover);
        theme.secondary_active = color(if mode.is_dark() {
            palette.rule
        } else {
            palette.selected
        });
        theme.secondary_foreground = theme.foreground;
        theme.muted = theme.secondary;
        theme.muted_foreground = color(palette.muted);
        theme.accent = theme.secondary_hover;
        theme.accent_foreground = theme.foreground;
        theme.popover = theme.secondary;
        theme.popover_foreground = theme.foreground;
        theme.colors.list = theme.popover;
        theme.list_hover = theme.secondary_hover;
        theme.list_active = color(palette.selected);
        theme.list_active_border = theme.ring;
        theme.list_highlight_foreground = theme.ring;
        theme.danger = color(palette.record_red);
        theme.danger_foreground = if mode.is_dark() {
            theme.background
        } else {
            theme.popover
        };
        theme.info = color(palette.secondary);
        theme.success = theme.info;
        theme.warning = theme.ring;
        theme.button = theme.secondary;
        theme.button_hover = theme.secondary_hover;
        theme.button_active = theme.secondary_active;
        theme.button_foreground = theme.foreground;
        theme.button_primary = color(palette.amber_fill);
        theme.button_primary_hover = color(palette.primary_hover);
        theme.button_primary_active = color(palette.primary_active);
        theme.button_primary_foreground = color(palette.on_amber);
        theme.button_secondary = theme.secondary;
        theme.button_secondary_hover = theme.secondary_hover;
        theme.button_secondary_active = theme.secondary_active;
        theme.button_secondary_foreground = theme.secondary_foreground;
        theme.button_danger = theme.secondary;
        theme.button_danger_hover = color(palette.danger_hover);
        theme.button_danger_active = color(palette.danger_active);
        theme.button_danger_foreground = theme.foreground;
        theme.scrollbar_thumb = theme.input;
        theme.scrollbar_thumb_hover = theme.info;
        theme.link = theme.ring;
        theme.link_hover = theme.primary_hover;
        theme.link_active = theme.primary_active;
        theme.overlay = color(Theme::DARK.rail).opacity(0.7);
        theme.switch = theme.input;
        theme.switch_thumb = color(palette.rail);
        theme.selection = color(palette.selection_fill);
        theme.skeleton = theme.accent;
        theme.tab = theme.background;
        theme.tab_bar = theme.background;
        theme.tab_foreground = theme.muted_foreground;
        theme.tab_active = theme.background;
        theme.tab_active_foreground = theme.foreground;
        theme.title_bar = theme.background;
        theme.title_bar_border = theme.border;
        theme.progress_bar = theme.ring;
    });
}

pub fn load_fonts(cx: &App) -> gpui::Result<()> {
    let fonts: [&[u8]; 4] = [
        include_bytes!("../assets/fonts/Barlow-Regular.ttf"),
        include_bytes!("../assets/fonts/Barlow-Medium.ttf"),
        include_bytes!("../assets/fonts/Barlow-SemiBold.ttf"),
        // Carries name IDs 21/22 ("Barlow Condensed" / "SemiBold"). Without them Windows
        // files it under "Barlow" as a condensed width, and LABEL_FONT falls back to Segoe UI.
        include_bytes!("../assets/fonts/BarlowCondensed-SemiBold.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
}
