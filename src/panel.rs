//! Panel derecho: cambios de Git, árbol de archivos, archivos abiertos e imágenes.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use agent_lite_core::{activity::file_name, git, process};
use gpui_kit::{
    component::{
        diff::{Diff, DiffFile, DiffState},
        h_flex,
        input::{Editor, EditorState},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    icons::{self, IconName, icon_button},
    palette,
    scroll_area::scroll_area,
    transcript,
};

/// Un archivo mayor no se abre: el visor es para leer código, no volcados.
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Clone, PartialEq)]
pub enum Target {
    Changes,
    Files,
    File(PathBuf),
    Picture(u64),
}

enum View {
    Loading,
    Message(SharedString),
    Diff(Entity<DiffState>),
    Code(Entity<EditorState>),
    Markdown(SharedString),
    Picture(Arc<Image>),
    Tree,
}

struct Tab {
    target: Target,
    title: SharedString,
    view: View,
    /// Lectura en curso; cerrar la pestaña la cancela.
    _loading: Option<Task<()>>,
}

#[derive(Default)]
pub struct Panel {
    pub open: bool,
    /// Tapa el chat.
    pub expanded: bool,
    tabs: Vec<Tab>,
    active: usize,
    /// Carpetas desplegadas del árbol, con su contenido.
    tree: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
}

enum Loaded {
    Code(String),
    Markdown(String),
    Picture(Image),
    Message(String),
}

fn load_file(path: &Path) -> Loaded {
    let extension =
        path.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_lowercase();
    let picture = match extension.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "ico" => Some(ImageFormat::Ico),
        _ => None,
    };
    let size = match path.metadata() {
        Ok(data) if data.is_file() => data.len(),
        Ok(_) => return Loaded::Message("No es un archivo.".into()),
        Err(_) => return Loaded::Message("Este archivo ya no existe.".into()),
    };
    if size > MAX_FILE * if picture.is_some() { 20 } else { 1 } {
        return Loaded::Message("El archivo es demasiado grande para verlo aquí.".into());
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return Loaded::Message(format!("No pude leerlo: {error}")),
    };
    if let Some(format) = picture {
        return Loaded::Picture(Image::from_bytes(format, bytes));
    }
    match String::from_utf8(bytes) {
        Ok(text) if extension == "md" => Loaded::Markdown(text),
        Ok(text) => Loaded::Code(text),
        Err(_) => Loaded::Message("No es un archivo de texto.".into()),
    }
}

/// Nombre del lenguaje para el resaltado. Lo que no se conoce se muestra sin colores.
fn language(path: &Path) -> &'static str {
    let extension = path.extension().and_then(|extension| extension.to_str()).unwrap_or_default();
    match extension.to_lowercase().as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" => "typescript",
        "tsx" => "tsx",
        "json" => "json",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "html" | "svg" | "xml" => "html",
        "css" => "css",
        "sh" | "bash" => "bash",
        "ps1" => "powershell",
        "go" => "go",
        "java" => "java",
        "kt" => "kotlin",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" => "cpp",
        "cs" => "csharp",
        "php" => "php",
        "rb" => "ruby",
        "sql" => "sql",
        _ => "text",
    }
}

/// Carpetas primero y por orden alfabético, sin la de Git.
fn read_folder(folder: &Path) -> Vec<(PathBuf, bool)> {
    let mut items: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|item| item.file_name() != ".git")
        .map(|item| (item.path(), item.file_type().is_ok_and(|kind| kind.is_dir())))
        .collect();
    items.sort_by_cached_key(|(path, is_folder)| (!is_folder, file_name(path).to_lowercase()));
    items
}

/// Abre una terminal del sistema en la carpeta: la aplicación no incluye una propia.
pub fn open_terminal(folder: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        let terminal = process::hidden("wt.exe").arg("-d").arg(folder).spawn();
        if terminal.is_err() {
            process::hidden("cmd").args(["/C", "start", "powershell"]).current_dir(folder).spawn()?;
        }
    } else if cfg!(target_os = "macos") {
        process::hidden("open").args(["-a", "Terminal"]).arg(folder).spawn()?;
    } else {
        process::hidden("x-terminal-emulator").current_dir(folder).spawn()?;
    }
    Ok(())
}

impl Panel {
    /// Cierra todo: lo abierto era del chat anterior.
    pub fn clear(&mut self) {
        self.tabs.clear();
        self.tree.clear();
        self.active = 0;
    }

    /// El chat ha pasado a otra carpeta. Los archivos abiertos se quedan: su ruta es completa.
    pub fn change_folder(&mut self, folder: &Path) {
        self.tree.clear();
        if self.tabs.iter().any(|tab| tab.target == Target::Files) {
            self.tree.insert(folder.to_path_buf(), read_folder(folder));
        }
    }

    fn show(&mut self, target: Target, title: SharedString, view: View, loading: Option<Task<()>>) {
        self.open = true;
        let tab = Tab { target, title, view, _loading: loading };
        match self.tabs.iter().position(|other| other.target == tab.target) {
            Some(index) => {
                self.tabs[index] = tab;
                self.active = index;
            }
            None => {
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
            }
        }
    }

    fn set_view(&mut self, target: &Target, view: View) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.target == *target) {
            tab.view = view;
        }
    }

    pub fn open_picture(&mut self, image: Arc<Image>) {
        self.show(Target::Picture(image.id()), "Imagen".into(), View::Picture(image), None);
    }

    pub fn open_tree(&mut self, folder: &Path) {
        self.tree.insert(folder.to_path_buf(), read_folder(folder));
        self.show(Target::Files, "Archivos".into(), View::Tree, None);
    }

    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Chat>) {
        let target = Target::File(path.clone());
        let title = SharedString::from(file_name(&path));
        let read = cx.background_spawn({
            let path = path.clone();
            async move { load_file(&path) }
        });
        let task = cx.spawn_in(window, {
            let target = target.clone();
            async move |chat, cx| {
                let loaded = read.await;
                let _ = chat.update_in(cx, |chat, window, cx| {
                    let view = match loaded {
                        Loaded::Code(text) => View::Code(cx.new(|cx| {
                            EditorState::new(window, cx).language(language(&path)).default_value(text)
                        })),
                        Loaded::Markdown(text) => View::Markdown(text.into()),
                        Loaded::Picture(image) => View::Picture(Arc::new(image)),
                        Loaded::Message(text) => View::Message(text.into()),
                    };
                    chat.panel.set_view(&target, view);
                    cx.notify();
                });
            }
        });
        self.show(target, title, View::Loading, Some(task));
    }

    pub fn open_changes(&mut self, folder: PathBuf, cx: &mut Context<Chat>) {
        let read = cx.background_spawn(async move { git::working_tree_diff(&folder) });
        let task = cx.spawn(async move |chat, cx| {
            let diff = read.await;
            let _ = chat.update(cx, |chat, cx| {
                let view = match diff.as_deref().map(DiffFile::parse) {
                    None => View::Message("Esta carpeta no es un repositorio de Git.".into()),
                    Some(Err(_)) => View::Message("No pude interpretar los cambios de Git.".into()),
                    Some(Ok(files)) if files.is_empty() => {
                        View::Message("No hay cambios sin confirmar.".into())
                    }
                    Some(Ok(files)) => View::Diff(cx.new(|cx| DiffState::new(files, cx))),
                };
                chat.panel.set_view(&Target::Changes, view);
                cx.notify();
            });
        });
        self.show(Target::Changes, "Cambios".into(), View::Loading, Some(task));
    }

    pub fn shows_changes(&self) -> bool {
        self.open && self.tabs.iter().any(|tab| tab.target == Target::Changes)
    }

    pub fn active_target(&self) -> Option<Target> {
        self.tabs.get(self.active).map(|tab| tab.target.clone())
    }

    pub fn activate(&mut self, target: &Target) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.target == *target) {
            self.active = index;
        }
    }

    fn close_tab(&mut self, index: usize) {
        self.tabs.remove(index);
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// Pestañas, para la barra de título.
    pub fn render_tabs(&self, cx: &mut Context<Chat>) -> impl IntoElement + use<> {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let active = index == self.active;
                let name = match &tab.target {
                    Target::Changes => IconName::Diff,
                    Target::Files => IconName::Folder,
                    _ => IconName::File,
                };
                h_flex()
                    .id(("tab", index))
                    .role(Role::Tab)
                    .group("tab")
                    .h(px(28.))
                    .px_2()
                    .gap(px(6.))
                    .flex_shrink_0()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(if active { palette::SELECTED } else { palette::BACKGROUND }))
                    .cursor_pointer()
                    .when(active, |tab| tab.bg(rgb(palette::HOVER)))
                    .hover(|style| style.bg(rgb(palette::HOVER)))
                    .child(icons::icon(name, icons::MEDIUM))
                    .child(div().max_w(px(150.)).truncate().child(tab.title.clone()))
                    .child(
                        div()
                            .id("close")
                            .rounded_md()
                            .hover(|style| style.bg(rgb(palette::SELECTED)))
                            .when(!active, |close| {
                                close.opacity(0.).group_hover("tab", |style| style.opacity(1.))
                            })
                            .child(icons::icon(IconName::Close, icons::SMALL))
                            .on_click(cx.listener(move |chat, _, _, cx| {
                                cx.stop_propagation();
                                chat.panel.close_tab(index);
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |chat, _, _, cx| {
                        chat.panel.active = index;
                        cx.notify();
                    }))
            })
            .collect();
        let add = (!tabs.is_empty()).then(|| {
            icon_button("new-tab", IconName::Plus, icons::MEDIUM).tooltip("Abrir otra cosa").on_click(
                cx.listener(|chat, _, _, cx| {
                    // Sin pestaña activa se ven las opciones.
                    chat.panel.active = chat.panel.tabs.len();
                    cx.notify();
                }),
            )
        });
        // Sin `occlude`, pulsar una pestaña arrastraría la ventana.
        h_flex().id("tabs").occlude().min_w_0().gap_1().overflow_x_scroll().children(tabs).children(add)
    }

    pub fn render(
        &self,
        folder: Option<&PathBuf>,
        branch: Option<&SharedString>,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement + use<> {
        let tab = self.tabs.get(self.active);
        let heading = tab.and_then(|tab| match &tab.target {
            Target::Changes => {
                Some(format!("{} → árbol de trabajo", branch.map_or("HEAD", |branch| branch.as_ref())))
            }
            Target::File(path) => Some(transcript::short_path(path, folder.map(PathBuf::as_path))),
            _ => None,
        });
        v_flex()
            .size_full()
            .children(heading.map(|heading| {
                h_flex()
                    .h(px(36.))
                    .flex_shrink_0()
                    .px_4()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(palette::BORDER))
                    .child(div().flex_1().min_w_0().truncate().child(heading))
                    .child(
                        icon_button("refresh-tab", IconName::RefreshCw, icons::SMALL)
                            .tooltip("Volver a leer")
                            .on_click(cx.listener(|chat, _, window, cx| chat.refresh_panel(window, cx))),
                    )
            }))
            .child(div().flex_1().min_h_0().child(match tab {
                Some(tab) => self.render_view(tab, folder, cx),
                None => render_launcher(cx).into_any_element(),
            }))
    }

    fn render_view(&self, tab: &Tab, folder: Option<&PathBuf>, cx: &mut Context<Chat>) -> AnyElement {
        match &tab.view {
            View::Loading => message("Leyendo…".into()),
            View::Message(text) => message(text.clone()),
            View::Diff(state) => Diff::new(state).size_full().into_any_element(),
            View::Code(state) => div()
                .size_full()
                .font_family(palette::MONO)
                .text_size(px(13.))
                .child(Editor::new(state).readonly(true).appearance(false).bordered(false).h(relative(1.)))
                .into_any_element(),
            View::Markdown(text) => scroll_area(
                "document",
                v_flex().p_4().child(transcript::markdown("document-text", text.clone(), &cx.entity())),
            )
            .into_any_element(),
            View::Picture(image) => div()
                .size_full()
                .p_4()
                .child(img(image.clone()).size_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            View::Tree => {
                let mut rows = Vec::new();
                if let Some(folder) = folder {
                    self.tree_rows(folder, 0, &mut rows, cx);
                }
                scroll_area("tree", v_flex().p_2().children(rows)).into_any_element()
            }
        }
    }

    fn tree_rows(&self, folder: &Path, depth: usize, rows: &mut Vec<AnyElement>, cx: &mut Context<Chat>) {
        for (path, is_folder) in self.tree.get(folder).into_iter().flatten() {
            let open = self.tree.contains_key(path);
            let (target, is_folder) = (path.clone(), *is_folder);
            let icon = match (is_folder, open) {
                (true, true) => IconName::ChevronDown,
                (true, false) => IconName::ChevronRight,
                _ => IconName::File,
            };
            rows.push(
                h_flex()
                    .id(SharedString::from(format!("tree-{}", path.display())))
                    .role(Role::TreeItem)
                    .h(px(26.))
                    .flex_shrink_0()
                    .pl(px(8. + 14. * depth as f32))
                    .pr_2()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .hover(|style| style.bg(rgb(palette::HOVER)))
                    .child(icons::icon(icon, icons::SMALL).text_color(rgb(palette::MUTED)))
                    .child(div().min_w_0().truncate().child(file_name(path)))
                    .on_click(cx.listener(move |chat, _, window, cx| {
                        if !is_folder {
                            chat.open_file(target.clone(), window, cx);
                        } else if chat.panel.tree.remove(&target).is_none() {
                            let items = read_folder(&target);
                            chat.panel.tree.insert(target.clone(), items);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if open {
                self.tree_rows(path, depth + 1, rows, cx);
            }
        }
    }
}

fn message(text: SharedString) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .p_4()
        .text_size(px(14.))
        .text_color(rgb(palette::MUTED))
        .child(text)
        .into_any_element()
}

/// Lo que se puede abrir cuando no hay ninguna pestaña.
fn render_launcher(cx: &mut Context<Chat>) -> impl IntoElement + use<> {
    let item = |id: &'static str, icon: IconName, label: &'static str, keys: &'static str| {
        h_flex()
            .id(id)
            .role(Role::Button)
            .w(px(280.))
            .h(px(38.))
            .px_3()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(palette::HOVER)))
            .child(icons::icon(icon, icons::MEDIUM))
            .child(label)
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(rgb(palette::MUTED)).child(keys))
    };
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .text_size(px(14.))
        .child(
            item("open-changes", IconName::Diff, "Cambios", "Ctrl+Mayús+D")
                .on_click(cx.listener(|chat, _, window, cx| chat.open_changes(window, cx))),
        )
        .child(
            item("open-files", IconName::Folder, "Archivos", "Ctrl+Mayús+F")
                .on_click(cx.listener(|chat, _, window, cx| chat.open_tree(window, cx))),
        )
        .child(
            item("open-terminal", IconName::SquareTerminal, "Terminal del sistema", "")
                .on_click(cx.listener(|chat, _, _, cx| chat.open_terminal(cx))),
        )
}
