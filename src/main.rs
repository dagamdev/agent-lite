// Sin consola detrás de la ventana en las versiones finales.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chat;
mod logo;
mod palette;
mod sidebar;
mod smooth_scroll;
mod usage_meter;

use std::path::PathBuf;

use gpui_kit::{component::TitleBar, *};

/// Nombre que muestra Windows en la barra de tareas.
const APP_NAME: &str = "Agent Lite";

/// Opciones de arranque: `agent-lite [carpeta] [--model <modelo>]`.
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

    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        palette::apply(cx);
        cx.bind_keys([KeyBinding::new(
            if cfg!(target_os = "macos") { "cmd-k" } else { "ctrl-k" },
            chat::FocusSearch,
            None,
        )]);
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
            cx.new(|cx| chat::Chat::new(options.folder, options.model, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
