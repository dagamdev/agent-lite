//! Barra lateral: los chats guardados, agrupados por carpeta.

use std::{collections::HashSet, path::PathBuf};

use agent_lite_core::{history::SessionInfo, search};
use gpui_kit::{
    component::{
        Icon, IconName, Sizable as _, h_flex,
        input::{Input, InputState},
        scroll::ScrollableElement as _,
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{chat::Chat, palette};

pub const WIDTH: f32 = 300.;
/// Chats que se ven de cada carpeta antes de pulsar «Mostrar más».
const COLLAPSED_COUNT: usize = 5;

/// Resultados que se muestran de una búsqueda; para ver otros hay que afinarla.
const MAX_RESULTS: usize = 50;

const NO_FOLDER: &str = "Sin carpeta";

struct Group {
    folder: PathBuf,
    /// La carpeta se movió o se borró: el chat se puede leer, pero no continuar.
    missing: bool,
    sessions: Vec<SessionInfo>,
}

#[derive(Default)]
pub struct Sidebar {
    groups: Vec<Group>,
    closed: HashSet<PathBuf>,
    expanded: HashSet<PathBuf>,
    /// Texto buscado, ya pasado por `search::fold`. Vacío si no se busca nada.
    query: String,
}

/// Windows no distingue mayúsculas en las rutas.
fn same_folder(a: &PathBuf, b: &PathBuf) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

pub fn folder_name(folder: &std::path::Path) -> SharedString {
    // La app de escritorio crea estas carpetas para los chats que no tienen una propia.
    if folder.components().any(|part| part.as_os_str() == "scratch-workspaces") {
        return NO_FOLDER.into();
    }
    match folder.file_name() {
        Some(name) => name.to_string_lossy().into_owned().into(),
        None => folder.display().to_string().into(),
    }
}

impl Sidebar {
    /// Recibe los chats del más reciente al más antiguo; las carpetas van por orden alfabético y,
    /// al final, las que ya no existen.
    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>) {
        self.groups.clear();
        for session in sessions {
            match self.groups.iter_mut().find(|group| same_folder(&group.folder, &session.folder)) {
                Some(group) => group.sessions.push(session),
                None => self.groups.push(Group {
                    missing: !session.folder.is_dir(),
                    folder: session.folder.clone(),
                    sessions: vec![session],
                }),
            }
        }
        self.groups.sort_by_cached_key(|group| {
            let name = folder_name(&group.folder);
            (group.missing, name.as_ref() == NO_FOLDER, name.to_lowercase())
        });
    }

    pub fn find(&self, id: &str) -> Option<&SessionInfo> {
        self.groups.iter().flat_map(|group| &group.sessions).find(|session| session.id == id)
    }

    pub fn set_query(&mut self, text: &str) {
        self.query = search::fold(text.trim());
    }

    /// Chats que coinciden con la búsqueda, del más reciente al más antiguo.
    pub fn results(&self) -> Vec<&SessionInfo> {
        if self.query.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<_> = self
            .groups
            .iter()
            .flat_map(|group| {
                let folder = folder_name(&group.folder);
                group.sessions.iter().filter(move |session| {
                    search::matches(&self.query, &format!("{} {folder}", session.title))
                })
            })
            .collect();
        results.sort_by_key(|session| std::cmp::Reverse(session.modified));
        results
    }

    fn toggle(set: &mut HashSet<PathBuf>, folder: &PathBuf) {
        if !set.remove(folder) {
            set.insert(folder.clone());
        }
    }

    /// `footer` va debajo de la lista y no se desplaza con ella.
    pub fn render(
        &self,
        current: Option<&str>,
        search: &Entity<InputState>,
        footer: impl IntoElement,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement {
        let list: Vec<AnyElement> = if self.query.is_empty() {
            let groups = self.groups.iter().enumerate();
            groups
                .map(|(index, group)| self.render_group(index, group, current, cx).into_any_element())
                .collect()
        } else {
            self.render_results(current, cx)
        };
        v_flex()
            .w(px(WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(palette::SIDEBAR))
            .border_r_1()
            .border_color(rgb(palette::BORDER))
            .text_size(px(14.))
            .child(
                v_flex()
                    .p_2()
                    .gap_1()
                    .child(
                        row("new-chat", "Nuevo", false)
                            .child(Icon::new(IconName::Plus).small())
                            .child("Nuevo")
                            .on_click(cx.listener(|chat, _, window, cx| chat.new_chat(None, window, cx))),
                    )
                    .child(
                        Input::new(search)
                            .aria_label("Buscar chats")
                            .prefix(Icon::new(IconName::Search).small().text_color(rgb(palette::MUTED)))
                            .cleanable(true),
                    ),
            )
            .child(div().flex_1().min_h_0().child(
                v_flex().id("sessions").size_full().px_2().pb_4().children(list).overflow_y_scrollbar(),
            ))
            .child(footer)
    }

    fn render_results(&self, current: Option<&str>, cx: &mut Context<Chat>) -> Vec<AnyElement> {
        let results = self.results();
        let note = match results.len() {
            0 => "Ningún chat coincide".to_string(),
            1 => "1 chat".to_string(),
            total if total > MAX_RESULTS => format!("{MAX_RESULTS} de {total} chats"),
            total => format!("{total} chats"),
        };
        let note = div().px_2().py_1().text_size(px(13.)).text_color(rgb(palette::MUTED)).child(note);
        let rows = results.into_iter().take(MAX_RESULTS).map(|session| {
            let target = session.clone();
            let id = SharedString::from(format!("result-{}", session.id));
            row(id, session.title.clone(), current == Some(session.id.as_str()))
                .h(px(48.))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(div().truncate().child(SharedString::from(session.title.clone())))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(palette::MUTED))
                                .child(folder_name(&session.folder)),
                        ),
                )
                .on_click(cx.listener(move |chat, _, window, cx| chat.open(target.clone(), window, cx)))
                .into_any_element()
        });
        std::iter::once(note.into_any_element()).chain(rows).collect()
    }

    fn render_group(
        &self,
        index: usize,
        group: &Group,
        current: Option<&str>,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement + use<> {
        let closed = self.closed.contains(&group.folder);
        let expanded = self.expanded.contains(&group.folder);
        let visible = match (closed, expanded) {
            (true, _) => 0,
            (false, true) => group.sessions.len(),
            (false, false) => group.sessions.len().min(COLLAPSED_COUNT),
        };
        let hidden = group.sessions.len() - visible;
        let path: SharedString = group.folder.display().to_string().into();
        let (toggle_folder, new_folder, more_folder) =
            (group.folder.clone(), group.folder.clone(), group.folder.clone());

        v_flex()
            .w_full()
            .pt_4()
            .gap(px(2.))
            .child(
                h_flex()
                    .id(("group", index))
                    .role(Role::Button)
                    .aria_label(folder_name(&group.folder))
                    .aria_expanded(!closed)
                    .group("folder")
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .text_size(px(13.))
                    .text_color(rgb(palette::MUTED))
                    .cursor_pointer()
                    .child(div().min_w_0().truncate().child(folder_name(&group.folder)))
                    .when(group.missing, |header| header.child("(no existe)"))
                    .child(
                        Icon::new(if closed { IconName::ChevronRight } else { IconName::ChevronDown })
                            .xsmall(),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(("new-in", index))
                            .role(Role::Button)
                            .aria_label(format!("Chat nuevo en {}", folder_name(&group.folder)))
                            .p_1()
                            .rounded_md()
                            // Transparente y no oculto: un elemento oculto no recibe pulsaciones de accesibilidad.
                            .opacity(0.)
                            .group_hover("folder", |style| style.opacity(1.))
                            .hover(|style| style.bg(rgb(palette::SURFACE)))
                            .child(Icon::new(IconName::Plus).xsmall())
                            .on_click(cx.listener(move |chat, _, window, cx| {
                                cx.stop_propagation();
                                chat.new_chat(Some(new_folder.clone()), window, cx);
                            })),
                    )
                    .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                    .on_click(cx.listener(move |chat, _, _, cx| {
                        Self::toggle(&mut chat.sidebar.closed, &toggle_folder);
                        cx.notify();
                    })),
            )
            .children(group.sessions.iter().take(visible).map(|session| {
                let selected = current == Some(session.id.as_str());
                let target = session.clone();
                row(SharedString::from(session.id.clone()), session.title.clone(), selected)
                    .child(div().min_w_0().truncate().child(SharedString::from(session.title.clone())))
                    .on_click(cx.listener(move |chat, _, window, cx| chat.open(target.clone(), window, cx)))
            }))
            .when(!closed && (hidden > 0 || expanded), |list| {
                list.child(
                    row(("more", index), if expanded { "Mostrar menos" } else { "Mostrar más" }, false)
                        .text_size(px(13.))
                        .text_color(rgb(palette::MUTED))
                        .child(if expanded {
                            "Mostrar menos".to_string()
                        } else {
                            format!("Mostrar {hidden} más")
                        })
                        .on_click(cx.listener(move |chat, _, _, cx| {
                            Self::toggle(&mut chat.sidebar.expanded, &more_folder);
                            cx.notify();
                        })),
                )
            })
    }
}

fn row(id: impl Into<ElementId>, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let hover = if selected { palette::SELECTED } else { palette::HOVER };
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .w_full()
        .h(px(32.))
        .flex_shrink_0()
        .px_2()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .when(selected, |row| row.bg(rgb(palette::SELECTED)))
        .hover(move |style| style.bg(rgb(hover)))
}
