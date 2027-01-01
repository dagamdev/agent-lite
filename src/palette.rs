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
const HIGHLIGHT: u32 = 0x4c4c4c;
pub const BORDER: u32 = 0x303030;
pub const TEXT: u32 = 0xefefef;
pub const MUTED: u32 = 0x9e9e9e;
/// Menta del logo. Es claro: encima va texto oscuro.
pub const ACCENT: u32 = 0x78dca8;
/// Burbuja de los mensajes propios y código entre el texto.
pub const BUBBLE: u32 = 0x2a2a2a;
/// Partes del contexto: las tres que más ocupan se distinguen por color; el resto van en gris.
pub const CONTEXT: [u32; 3] = [0x338ced, 0xe76624, 0x00a888];
pub const CONTEXT_OTHER: u32 = 0x9e9e9e;
pub const CONTEXT_BUFFER: u32 = 0x666666;
pub const CONTEXT_FREE: u32 = 0x404040;
pub const SERIF: &str = "Georgia";
/// Chat que ha acabado sin que se haya visto.
pub const UNSEEN: u32 = 0x338ced;
/// Cambios en archivos.
pub const ADDED: u32 = 0x53c556;
pub const REMOVED: u32 = 0xe5716f;
pub const ADDED_BACKGROUND: u32 = 0x17301c;
pub const REMOVED_BACKGROUND: u32 = 0x381c1d;
/// Fondo de los comandos y el código.
pub const CODE: u32 = 0x141414;
pub const MONO: &str = "Consolas";
/// Medidores de uso: relleno y fondo de la barra.
pub const METER: u32 = 0x40b57d;
pub const METER_TRACK: u32 = 0x1b3a2d;
pub const METER_WARNING: u32 = 0xfbb315;
pub const METER_WARNING_TRACK: u32 = 0x463814;
pub const METER_CRITICAL: u32 = 0xdc3c3d;
pub const METER_CRITICAL_TRACK: u32 = 0x482324;
const ACCENT_HOVER: u32 = 0x8de9ab;
pub const ON_ACCENT: u32 = 0x00231d;

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let color = |hex: u32| -> Hsla { rgb(hex).into() };
        theme.background = color(BACKGROUND);
        theme.foreground = color(TEXT);
        // `BORDER` no se vería en los menús: es igual que su fondo.
        theme.border = color(SELECTED);
        theme.muted = color(HOVER);
        theme.muted_foreground = color(MUTED);
        theme.secondary = color(SURFACE);
        theme.secondary_foreground = color(TEXT);
        theme.secondary_hover = color(SELECTED);
        // Resalta los botones sin fondo, a media opacidad, y las filas de los menús. Tiene que distinguirse
        // de `SURFACE`, que es el fondo del cuadro de mensaje y de los propios menús.
        theme.accent = color(HIGHLIGHT);
        theme.accent_foreground = color(TEXT);
        theme.popover = color(SURFACE);
        theme.popover_foreground = color(TEXT);
        theme.table = color(BACKGROUND);
        theme.table_head = color(HOVER);
        theme.table_head_foreground = color(TEXT);
        theme.button_primary = color(ACCENT);
        theme.button_primary_hover = color(ACCENT_HOVER);
        theme.button_primary_active = color(ACCENT);
        theme.button_primary_foreground = color(ON_ACCENT);
        theme.danger = color(REMOVED);
        theme.caret = color(TEXT);
        theme.ring = color(SELECTED);
        theme.link = color(ACCENT);
        theme.scrollbar_thumb = color(0x555555);
    });
}
