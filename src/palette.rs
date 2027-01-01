//! Colores de la interfaz y su traslado al tema de los componentes.

use gpui_kit::{
    component::theme::{Theme, ThemeMode},
    *,
};

pub const BACKGROUND: u32 = 0x191919;
pub const SIDEBAR: u32 = 0x1f1f1f;
pub const SURFACE: u32 = 0x303030;
pub const SELECTED: u32 = 0x404040;
pub const HOVER: u32 = 0x2a2a2a;
pub const BORDER: u32 = 0x303030;
pub const TEXT: u32 = 0xefefef;
pub const MUTED: u32 = 0x9e9e9e;
/// Menta del logo. Es claro: encima va texto oscuro.
pub const ACCENT: u32 = 0x78dca8;
/// Medidores de uso: relleno y fondo de la barra.
pub const METER: u32 = 0x40b57d;
pub const METER_TRACK: u32 = 0x1b3a2d;
pub const METER_WARNING: u32 = 0xfbb315;
pub const METER_WARNING_TRACK: u32 = 0x463814;
pub const METER_CRITICAL: u32 = 0xdc3c3d;
pub const METER_CRITICAL_TRACK: u32 = 0x482324;
const ACCENT_HOVER: u32 = 0x8de9ab;
const ON_ACCENT: u32 = 0x00231d;

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex: u32| -> Hsla { rgb(hex).into() };
        theme.background = color(BACKGROUND);
        theme.foreground = color(TEXT);
        theme.border = color(BORDER);
        theme.muted = color(HOVER);
        theme.muted_foreground = color(MUTED);
        theme.secondary = color(SURFACE);
        theme.secondary_foreground = color(TEXT);
        theme.secondary_hover = color(SELECTED);
        theme.accent = color(SURFACE);
        theme.accent_foreground = color(TEXT);
        theme.button_primary = color(ACCENT);
        theme.button_primary_hover = color(ACCENT_HOVER);
        theme.button_primary_active = color(ACCENT);
        theme.button_primary_foreground = color(ON_ACCENT);
        theme.caret = color(TEXT);
        theme.ring = color(SELECTED);
        theme.link = color(ACCENT);
        theme.scrollbar_thumb = color(0x555555);
    });
}
