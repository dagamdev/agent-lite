// Sin consola detrás de la ventana en las versiones finales.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chat;
mod composer;
mod conversation;
mod details;
mod icons;
mod live;
mod menu;
mod palette;
mod panel;
mod request;
mod scroll_area;
mod sidebar;
mod smooth_scroll;
mod transcript;
mod usage_meter;

use std::path::PathBuf;

use gpui_kit::{component::TitleBar, *};

/// Nombre que muestra Windows en la barra de tareas.
const APP_NAME: &str = "Claulite";

/// Atajo con la tecla principal de cada sistema.
macro_rules! key {
    ($keys:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $keys) } else { concat!("ctrl-", $keys) }
    };
}

/// Opciones de arranque: `claulite [carpeta] [--model <modelo>]`.
#[derive(Default)]
struct Options {
    folder: Option<PathBuf>,
    model: Option<String>,
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Options {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        if arg == "--model" {
            options.model = args.next();
        } else {
            options.folder = Some(PathBuf::from(arg)).filter(|path| path.is_dir());
        }
    }
    options
}

fn main() {
    let options = parse_options(std::env::args().skip(1));

    gpui_kit::application().with_assets(icons::AppIcons).run(move |cx| {
        gpui_kit::init(cx);
        // Los textos propios de los componentes: menús, avisos y comparación de archivos.
        gpui_kit::component::set_locale("es");
        palette::apply(cx);
        cx.bind_keys([
            KeyBinding::new(key!("n"), chat::NewChat, None),
            KeyBinding::new(key!("k"), chat::FocusSearch, None),
            KeyBinding::new(key!("u"), chat::AttachFiles, None),
            KeyBinding::new(key!("shift-d"), chat::OpenChanges, None),
            KeyBinding::new(key!("shift-f"), chat::OpenFiles, None),
        ]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(480.), px(420.))),
            // La barra de título la dibuja la propia aplicación.
            titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..TitleBar::title_bar_options() }),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(window_options, cx, move |window, cx| {
            let chat = cx.new(|cx| chat::Chat::new(options.folder, options.model, window, cx));
            cx.new(|cx| live::Shell::new(chat, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
