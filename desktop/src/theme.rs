use std::{borrow::Cow, sync::LazyLock};

use gpui::{App, Div, FontFeatures, FontWeight, ParentElement, Styled, div, px, rgb};

pub const GROUND: u32 = 0x161412;
pub const RAIL: u32 = 0x110f0e;
pub const SURFACE: u32 = 0x1e1b18;
pub const HOVER: u32 = 0x282420;
pub const RULE: u32 = 0x36312b;
pub const CONTROL_EDGE: u32 = 0x746b60;
pub const PAPER: u32 = 0xefe9df;
pub const SECONDARY: u32 = 0xb3aa9c;
pub const MUTED: u32 = 0x958c7f;
pub const AMBER: u32 = 0xf0a640;
pub const ON_AMBER: u32 = GROUND;
pub const RECORD_RED: u32 = 0xe5484d;
pub const PENCIL: [u32; 6] = [0xd9776b, 0x7fa7a0, 0xa58fd0, 0xd2b25c, 0x8fb46a, 0x6f9fd8];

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
pub const CONTENT_MAX: f32 = 1536.;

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

pub const WORDMARK: Type = Type::condensed(22., 28.);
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
    let mark = div().relative().size(px(20.)).flex_shrink_0().children(
        [
            (1., 3., 11., AMBER),
            (5., 8.5, 14., PENCIL[1]),
            (1., 14., 8., PENCIL[0]),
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
    WORDMARK
        .style(div())
        .flex()
        .items_center()
        .gap(px(10.))
        .child(mark)
        .child("Parley")
}

pub fn panel() -> Div {
    div()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(RULE))
        .rounded(px(PANEL))
}

/// Initializes `gpui-component` and maps its dark theme onto the Parley tokens, so its inputs,
/// buttons, dialogs and notifications match `DESIGN.md`. Call once after [`load_fonts`].
pub fn install_components(cx: &mut App) {
    gpui_component::init(cx);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    gpui_component::Theme::update(cx, |theme| {
        let color = |hex: u32| -> gpui::Hsla { rgb(hex).into() };
        theme.font_family = BODY_FONT.into();
        theme.font_size = px(14.);
        theme.radius = px(CONTROL);
        theme.radius_lg = px(PANEL);
        theme.shadow = false;
        theme.background = color(GROUND);
        theme.foreground = color(PAPER);
        theme.border = color(RULE);
        theme.input = color(CONTROL_EDGE);
        theme.ring = color(AMBER);
        theme.caret = color(AMBER);
        theme.primary = color(AMBER);
        theme.primary_hover = color(0xf3b45f);
        theme.primary_active = color(0xd99330);
        theme.primary_foreground = color(ON_AMBER);
        theme.secondary = color(SURFACE);
        theme.secondary_hover = color(HOVER);
        theme.secondary_active = color(RULE);
        theme.secondary_foreground = color(PAPER);
        theme.muted = color(SURFACE);
        theme.muted_foreground = color(MUTED);
        theme.accent = color(HOVER);
        theme.accent_foreground = color(PAPER);
        theme.popover = color(SURFACE);
        theme.popover_foreground = color(PAPER);
        theme.list_hover = color(HOVER);
        theme.list_active = color(HOVER);
        theme.danger = color(RECORD_RED);
        theme.danger_foreground = color(PAPER);
        theme.button = theme.secondary;
        theme.button_hover = theme.secondary_hover;
        theme.button_active = theme.secondary_active;
        theme.button_foreground = theme.foreground;
        theme.button_primary = theme.primary;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.button_primary_foreground = theme.primary_foreground;
        theme.button_secondary = theme.secondary;
        theme.button_secondary_hover = theme.secondary_hover;
        theme.button_secondary_active = theme.secondary_active;
        theme.button_secondary_foreground = theme.secondary_foreground;
        theme.button_danger = theme.danger;
        theme.button_danger_hover = theme.danger;
        theme.button_danger_active = theme.danger;
        theme.button_danger_foreground = color(GROUND);
        theme.link = theme.primary;
        theme.link_hover = theme.primary_hover;
        theme.link_active = theme.primary_active;
        theme.overlay = color(RAIL).opacity(0.7);
        theme.switch = color(CONTROL_EDGE);
        theme.switch_thumb = color(RAIL);
        theme.selection = color(AMBER).opacity(0.35);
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
