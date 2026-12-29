use gpui::{App, Hsla, Window, black, rgb};
use gpui_kit::component::{Theme, ThemeMode};
use starter::config::{Config, ThemeName};

#[derive(Clone, Copy)]
pub struct Palette {
    pub base: Hsla,
    pub surface: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub green: Hsla,
    pub yellow: Hsla,
    pub red: Hsla,
}

pub fn palette(name: ThemeName) -> Palette {
    // Preserve the four original palettes for existing preferences.
    let values = match name {
        ThemeName::Porcelain => [
            0xfdfdfd, 0xf1f2f4, 0xdfe1e5, 0x1d2025, 0x616670, 0x1464c0, 0x19754d, 0x975607,
            0xbd3431,
        ],
        ThemeName::Graphite => [
            0x202124, 0x2b2d31, 0x3a3d42, 0xf2f3f5, 0xb0b5bd, 0x85b9f7, 0x79d69b, 0xeaba70,
            0xff8782,
        ],
        ThemeName::Catppuccin => [
            0x1e1e2e, 0x313244, 0x45475a, 0xcdd6f4, 0xa6adc8, 0x89b4fa, 0xa6e3a1, 0xf9e2af,
            0xf38ba8,
        ],
        ThemeName::Everforest => [
            0x2d353b, 0x343f44, 0x475258, 0xd3c6aa, 0x9da9a0, 0x7fbbb3, 0xa7c080, 0xdbbc7f,
            0xe67e80,
        ],
        ThemeName::Gruvbox => [
            0x282828, 0x3c3836, 0x504945, 0xd4be98, 0xbdae93, 0x7daea3, 0xa9b665, 0xd8a657,
            0xea6962,
        ],
        ThemeName::CatppuccinLatte => [
            0xeff1f5, 0xe6e9ef, 0xccd0da, 0x4c4f69, 0x6c6f85, 0x1e66f5, 0x40a02b, 0xdf8e1d,
            0xd20f39,
        ],
    };
    let [
        base,
        surface,
        border,
        text,
        muted,
        accent,
        green,
        yellow,
        red,
    ] = values.map(|v| rgb(v).into());
    Palette {
        base,
        surface,
        border,
        text,
        muted,
        accent,
        green,
        yellow,
        red,
    }
}

pub fn apply(name: ThemeName, config: &Config, window: &mut Window, cx: &mut App) {
    Theme::change(
        if matches!(name, ThemeName::CatppuccinLatte | ThemeName::Porcelain) {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        Some(window),
        cx,
    );
    let p = palette(name);
    Theme::update(cx, |theme| {
        theme.background = p.base;
        theme.foreground = p.text;
        theme.border = p.border;
        theme.accent = p.base.blend(p.accent.opacity(0.13));
        theme.secondary = p.surface;
        theme.secondary_foreground = p.text;
        theme.secondary_hover = p.base.blend(p.accent.opacity(0.10));
        theme.secondary_active = p.base.blend(p.accent.opacity(0.18));
        theme.radius = gpui::px(8.);
        theme.radius_lg = gpui::px(13.);
        theme.accent_foreground = p.text;
        theme.muted = p.surface;
        theme.muted_foreground = p.muted;
        theme.primary = p.accent;
        theme.primary_foreground = p.base;
        theme.primary_hover = p.accent.blend(black().opacity(0.10));
        theme.primary_active = p.accent.blend(black().opacity(0.22));
        theme.button_primary = p.accent;
        theme.button_primary_foreground = p.base;
        theme.button_primary_hover = theme.primary_hover;
        theme.button_primary_active = theme.primary_active;
        theme.caret = p.accent;
        theme.input = p.border;
        theme.ring = p.accent;
        theme.selection = p.accent.opacity(0.27);
        theme.list_active = theme.accent;
        theme.list_hover = p.surface;
        theme.popover = p.base;
        theme.popover_foreground = p.text;
        theme.danger = p.red;
        theme.success = p.green;
        theme.warning = p.yellow;
        theme.mono_font_family = config.monospace_font.clone().into();
    });
}
