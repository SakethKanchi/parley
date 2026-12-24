use super::*;

fn luminance(hex: u32) -> f64 {
    [(16, 0.2126), (8, 0.7152), (0, 0.0722)]
        .into_iter()
        .map(|(shift, weight)| {
            let channel = f64::from((hex >> shift) & 0xff) / 255.;
            weight
                * if channel <= 0.04045 {
                    channel / 12.92
                } else {
                    ((channel + 0.055) / 1.055).powf(2.4)
                }
        })
        .sum()
}

fn contrast(foreground: u32, background: u32, minimum: f64) {
    let (a, b) = (luminance(foreground), luminance(background));
    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
    assert!(
        ratio >= minimum,
        "#{foreground:06x} on #{background:06x}: {ratio:.2}:1 (need {minimum}:1)"
    );
}

#[test]
fn parley_palettes_meet_aa_contrast() {
    for theme in [Theme::DARK, Theme::LIGHT] {
        for surface in [
            theme.ground,
            theme.rail,
            theme.surface,
            theme.hover,
            theme.selected,
        ] {
            for text in [theme.paper, theme.secondary, theme.muted, theme.amber] {
                contrast(text, surface, 4.5);
            }
            for mark in [theme.control_edge, theme.amber, theme.record_red]
                .into_iter()
                .chain(theme.pencil)
            {
                contrast(mark, surface, 3.);
            }
        }
        contrast(theme.paper, theme.danger_hover, 4.5);
        contrast(theme.paper, theme.danger_active, 4.5);
        contrast(theme.paper, theme.selection_fill, 4.5);
        contrast(theme.paper, theme.search_highlight, 4.5);
        contrast(theme.on_badge, theme.secondary, 4.5);
        for fill in [theme.amber_fill, theme.primary_hover, theme.primary_active] {
            contrast(theme.on_amber, fill, 4.5);
        }
        for fill in theme.avatar {
            contrast(theme.on_avatar, fill, 4.5);
        }
    }
}
