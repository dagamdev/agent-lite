//! Barra lateral: los chats guardados, agrupados por carpeta.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use claulite_core::{
    history::SessionInfo,
    search,
    settings::{GroupBy, SCRATCH, Settings, SortBy},
};
use gpui_kit::{
    component::{
        Icon, Sizable as _, h_flex,
        input::{Input, InputState},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    conversation::Mark,
    icons::{self, IconName, icon, icon_button},
    live, palette,
    scroll_area::scroll_area,
};

pub const WIDTH: f32 = 300.;
/// Chats que se ven de cada carpeta antes de pulsar «Mostrar más».
const COLLAPSED_COUNT: usize = 5;

/// Resultados que se muestran de una búsqueda; para ver otros hay que afinarla.
const MAX_RESULTS: usize = 50;

const NO_FOLDER: &str = "Sin carpeta";

const PINNED: &str = "Fijados";
/// Chats que solo se pueden leer. No confundir con `NO_FOLDER`, los que no son de ningún proyecto.
const ORPHANS: &str = "Carpeta no encontrada";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Opciones de «Última actividad», en días.
const PERIODS: [(u64, &str); 4] =
    [(0, "Cualquier fecha"), (1, "Último día"), (7, "Últimos 7 días"), (30, "Últimos 30 días")];

/// Estado de los chats que no están en reposo, por su identificador.
pub type Marks<'a> = HashMap<&'a str, Mark>;

struct Group {
    title: SharedString,
    /// Solo si el grupo es una carpeta.
    folder: Option<PathBuf>,
    sessions: Vec<SessionInfo>,
}

pub struct Sidebar {
    /// Todos los chats, del más reciente al más antiguo.
    sessions: Vec<SessionInfo>,
    groups: Vec<Group>,
    closed: HashSet<SharedString>,
    expanded: HashSet<SharedString>,
    /// Texto buscado, ya pasado por `search::fold`. Vacío si no se busca nada.
    query: String,
}

/// Windows no distingue mayúsculas en las rutas.
pub fn same_folder(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Carpeta creada para un chat sin proyecto, por esta aplicación o por la de Claude.
pub fn is_scratch(folder: &Path) -> bool {
    folder.components().any(|part| part.as_os_str() == SCRATCH)
}

pub fn folder_name(folder: &std::path::Path) -> SharedString {
    if is_scratch(folder) {
        return NO_FOLDER.into();
    }
    match folder.file_name() {
        Some(name) => name.to_string_lossy().into_owned().into(),
        None => folder.display().to_string().into(),
    }
}

impl Default for Sidebar {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            groups: Vec::new(),
            // Empieza plegado: son chats que ya no se usan.
            closed: HashSet::from([ORPHANS.into()]),
            expanded: HashSet::new(),
            query: String::new(),
        }
    }
}

impl Sidebar {
    /// Recibe los chats del más reciente al más antiguo.
    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, settings: &Settings) {
        self.sessions = sessions;
        self.rebuild(settings);
    }

    /// Reparte los chats según las preferencias. Los fijados van siempre arriba y sin filtrar; los que se
    /// quedaron sin carpeta, abajo.
    pub fn rebuild(&mut self, settings: &Settings) {
        let (pinned, mut rest): (Vec<_>, Vec<_>) =
            self.sessions.iter().cloned().partition(|session| settings.pinned.contains(&session.id));
        let now = SystemTime::now();
        let age = |session: &SessionInfo| now.duration_since(session.modified).unwrap_or_default();
        if settings.recent_days > 0 {
            rest.retain(|session| age(session) <= DAY * settings.recent_days as u32);
        }
        if settings.sort_by == SortBy::Title {
            rest.sort_by_cached_key(|session| search::fold(&session.title));
        }

        let (orphans, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|session| session.orphan);

        let group = |title: SharedString, sessions| Group { title, folder: None, sessions };
        let mut groups: Vec<Group> = Vec::new();
        match settings.group_by {
            GroupBy::Folder => {
                for session in rest {
                    let scratch = is_scratch(&session.folder);
                    // Cada chat sin proyecto tiene su propia carpeta, pero van todos juntos.
                    let same = |group: &&mut Group| match &group.folder {
                        Some(folder) => same_folder(folder, &session.folder),
                        None => scratch,
                    };
                    match groups.iter_mut().find(same) {
                        Some(group) => group.sessions.push(session),
                        None => groups.push(Group {
                            title: folder_name(&session.folder),
                            folder: (!scratch).then(|| session.folder.clone()),
                            sessions: vec![session],
                        }),
                    }
                }
                // Por orden alfabético y, al final, los chats sin proyecto.
                groups.sort_by_cached_key(|group| {
                    (group.title.as_ref() == NO_FOLDER, group.title.to_lowercase())
                });
            }
            GroupBy::Date => {
                let mut older = rest;
                let limits = [(1, "Último día"), (7, "Últimos 7 días"), (30, "Últimos 30 días")];
                for (days, title) in limits {
                    let (inside, outside) = older.into_iter().partition(|session| age(session) <= DAY * days);
                    groups.push(group(title.into(), inside));
                    older = outside;
                }
                groups.push(group("Anteriores".into(), older));
            }
            GroupBy::Nothing => groups.push(group("Chats".into(), rest)),
        }
        groups.insert(0, group(PINNED.into(), pinned));
        groups.push(group(ORPHANS.into(), orphans));
        groups.retain(|group| !group.sessions.is_empty());
        self.groups = groups;
    }

    pub fn find(&self, id: &str) -> Option<&SessionInfo> {
        self.sessions.iter().find(|session| session.id == id)
    }

    /// Carpetas usadas hace poco.
    pub fn recent_folders(&self, limit: usize) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = Vec::new();
        for session in &self.sessions {
            let folder = &session.folder;
            if folders.len() < limit
                && !session.orphan
                && !is_scratch(folder)
                && !folders.iter().any(|other| same_folder(other, folder))
            {
                folders.push(folder.clone());
            }
        }
        folders
    }

    pub fn set_query(&mut self, text: &str) {
        self.query = search::fold(text.trim());
    }

    /// Chats que coinciden con la búsqueda, del más reciente al más antiguo. Los que no se pueden continuar van
    /// al final.
    pub fn results(&self) -> Vec<&SessionInfo> {
        if self.query.is_empty() {
            return Vec::new();
        }
        let mut results: Vec<_> = self
            .sessions
            .iter()
            .filter(|session| {
                let text = format!("{} {}", session.title, folder_name(&session.folder));
                search::matches(&self.query, &text)
            })
            .collect();
        results.sort_by_key(|session| session.orphan);
        results
    }

    fn toggle(set: &mut HashSet<SharedString>, title: &SharedString) {
        if !set.remove(title) {
            set.insert(title.clone());
        }
    }

    /// `footer` va debajo de la lista y no se desplaza con ella.
    pub fn render(
        &self,
        current: Option<&str>,
        marks: &Marks,
        search: &Entity<InputState>,
        settings: &Settings,
        footer: impl IntoElement,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement {
        let list: Vec<AnyElement> = if self.query.is_empty() {
            let groups = self.groups.iter().enumerate();
            groups
                .map(|(index, group)| {
                    self.render_group(index, group, current, marks, settings, cx).into_any_element()
                })
                .collect()
        } else {
            self.render_results(current, marks, settings, cx)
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
                    .gap(px(2.))
                    .child(
                        row("new-chat", "Nuevo", current.is_none())
                            .group("new")
                            .child(icon(IconName::Plus, icons::LARGE))
                            .child("Nuevo")
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette::MUTED))
                                    .opacity(0.)
                                    .group_hover("new", |style| style.opacity(1.))
                                    .child(if cfg!(target_os = "macos") { "⌘N" } else { "Ctrl+N" }),
                            )
                            .on_click(cx.listener(|chat, _, window, cx| chat.new_chat(None, window, cx))),
                    )
                    // Una fila más de la lista, aunque se escribe en ella.
                    .child(
                        h_flex()
                            .h(px(32.))
                            .pl(px(10.))
                            .rounded_md()
                            .hover(|style| style.bg(rgb(palette::HOVER)))
                            .child(icon(IconName::Search, icons::MEDIUM).flex_shrink_0())
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(search)
                                        .aria_label("Buscar chats")
                                        .appearance(false)
                                        .bordered(false)
                                        .cleanable(true),
                                ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(scroll_area("sessions", v_flex().px_2().pb_4().children(list))),
            )
            .child(footer)
    }

    fn render_results(
        &self,
        current: Option<&str>,
        marks: &Marks,
        settings: &Settings,
        cx: &mut Context<Chat>,
    ) -> Vec<AnyElement> {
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
            let selected = current == Some(session.id.as_str());
            let mut folder = folder_name(&session.folder);
            if session.orphan {
                folder = format!("{folder} · no encontrada").into();
            }
            let mark = marks.get(session.id.as_str()).copied();
            session_row(id, session, selected, mark, settings, title_and_folder(session, folder), cx)
                .h(px(48.))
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
        marks: &Marks,
        settings: &Settings,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement + use<> {
        let closed = self.closed.contains(&group.title);
        let expanded = self.expanded.contains(&group.title);
        let visible = match (closed, expanded) {
            (true, _) => 0,
            (false, true) => group.sessions.len(),
            (false, false) => group.sessions.len().min(COLLAPSED_COUNT),
        };
        // Un chat que trabaja o espera respuesta se ve aunque su grupo esté plegado.
        let shown: Vec<_> = group
            .sessions
            .iter()
            .enumerate()
            .filter(|(position, session)| *position < visible || marks.contains_key(session.id.as_str()))
            .map(|(_, session)| session)
            .collect();
        let hidden = group.sessions.len() - shown.len();
        let path = group.folder.as_ref().map(|folder| SharedString::from(folder.display().to_string()));
        let (toggle_title, more_title) = (group.title.clone(), group.title.clone());
        let new_chat = group.folder.clone().map(|folder| {
            div()
                .id(("new-in", index))
                .role(Role::Button)
                .aria_label(format!("Chat nuevo en {}", group.title))
                .p_1()
                .rounded_md()
                // Transparente y no oculto: un elemento oculto no recibe pulsaciones de accesibilidad.
                .opacity(0.)
                .group_hover("folder", |style| style.opacity(1.))
                .hover(|style| style.bg(rgb(palette::SURFACE)))
                .child(icon(IconName::Plus, icons::SMALL))
                .on_click(cx.listener(move |chat, _, window, cx| {
                    cx.stop_propagation();
                    chat.new_chat(Some(folder.clone()), window, cx);
                }))
        });
        let filter = div()
            .id(("filter-in", index))
            // El menú heredaría la letra del encabezado.
            .font_weight(FontWeight::NORMAL)
            .text_size(px(14.))
            .opacity(0.)
            .group_hover("folder", |style| style.opacity(1.))
            // Abrir el menú no debe plegar el grupo.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(render_filter(("filter", index), settings, cx));

        v_flex()
            .w_full()
            .pt(px(22.))
            .gap(px(2.))
            .child(
                h_flex()
                    .id(("group", index))
                    .role(Role::Button)
                    .aria_label(group.title.clone())
                    .aria_expanded(!closed)
                    .group("folder")
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette::MUTED))
                    .cursor_pointer()
                    .hover(|style| style.text_color(rgb(palette::TEXT)))
                    .child(div().min_w_0().truncate().child(group.title.clone()))
                    .child(
                        Icon::new(if closed { IconName::ChevronRight } else { IconName::ChevronDown })
                            .xsmall(),
                    )
                    .child(div().flex_1())
                    .child(filter)
                    .children(new_chat)
                    .when_some(path, |header, path| {
                        header.tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                    })
                    .on_click(cx.listener(move |chat, _, _, cx| {
                        Self::toggle(&mut chat.sidebar.closed, &toggle_title);
                        cx.notify();
                    })),
            )
            .children(shown.into_iter().map(|session| {
                let selected = current == Some(session.id.as_str());
                let target = session.clone();
                // En los demás grupos la carpeta ya está en el encabezado, o no importa.
                let with_folder = group.title.as_ref() == ORPHANS;
                let content = if with_folder {
                    title_and_folder(session, folder_name(&session.folder))
                } else {
                    div().flex_1().min_w_0().truncate().child(SharedString::from(session.title.clone()))
                };
                let mark = marks.get(session.id.as_str()).copied();
                session_row(session.id.clone().into(), session, selected, mark, settings, content, cx)
                    .when(with_folder, |row| row.h(px(48.)))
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
                            Self::toggle(&mut chat.sidebar.expanded, &more_title);
                            cx.notify();
                        })),
                )
            })
    }
}

/// Título de un chat y, debajo, su carpeta.
fn title_and_folder(session: &SessionInfo, folder: SharedString) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(div().truncate().child(SharedString::from(session.title.clone())))
        .child(div().truncate().text_size(px(12.)).text_color(rgb(palette::MUTED)).child(folder))
}

/// Lo que se puede hacer con un chat guardado.
pub fn chat_menu(
    session: &SessionInfo,
    settings: &Settings,
    cx: &Context<Chat>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<> {
    let chat = cx.entity().downgrade();
    let pinned = settings.pinned.contains(&session.id);
    let (session_id, folder, session) = (session.id.clone(), session.folder.clone(), session.clone());
    move |menu, _, _| {
        let (deleting, session) = (chat.clone(), session.clone());
        let (moving, moved_id) = (chat.clone(), session_id.clone());
        let (chat, pinned_id, copied_id) = (chat.clone(), session_id.clone(), session_id.clone());
        let (exists, folder) = (folder.is_dir(), folder.clone());
        menu.item(PopupMenuItem::new(if pinned { "Quitar de fijados" } else { "Fijar" }).on_click(
            move |_, _, cx| {
                let _ = chat.update(cx, |chat, cx| chat.toggle_pinned(&pinned_id, cx));
            },
        ))
        .item(
            PopupMenuItem::new("Abrir la carpeta")
                .disabled(!exists)
                .on_click(move |_, _, cx| cx.reveal_path(&folder)),
        )
        .item(PopupMenuItem::new("Mover a otra carpeta…").on_click(move |_, window, cx| {
            let _ = moving.update(cx, |chat, cx| chat.pick_new_folder(moved_id.clone(), window, cx));
        }))
        .item(PopupMenuItem::new("Copiar el identificador").on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copied_id.clone()));
        }))
        .separator()
        .item(PopupMenuItem::new("Eliminar").danger().on_click(move |_, window, cx| {
            let _ = deleting.update(cx, |chat, cx| chat.confirm_delete(session.clone(), window, cx));
        }))
    }
}

pub fn mark_label(mark: Mark) -> &'static str {
    match mark {
        Mark::Working => "Claude está trabajando",
        Mark::Waiting => "Claude espera tu respuesta",
        Mark::Finished => "Claude ha acabado",
    }
}

/// Fila de un chat con su menú, que aparece al pasar por encima.
fn session_row(
    id: SharedString,
    session: &SessionInfo,
    selected: bool,
    mark: Option<Mark>,
    settings: &Settings,
    content: impl IntoElement,
    cx: &mut Context<Chat>,
) -> Stateful<Div> {
    let menu = icon_button(SharedString::from(format!("menu-{id}")), IconName::Ellipsis, icons::SMALL)
        .dropdown_menu(chat_menu(session, settings, cx));
    // Encima del título y no a su lado, para no quitarle sitio cuando no se ve.
    let background = rgb(if selected { palette::SELECTED } else { palette::HOVER });
    let label = match mark {
        Some(mark) => format!("{}. {}", session.title, mark_label(mark)),
        None => session.title.clone(),
    };
    let row =
        row(id, label, selected).relative().group("session").child(content).when_some(mark, |row, mark| {
            row.child(live::mark_dot(mark))
                .tooltip(move |window, cx| Tooltip::new(mark_label(mark)).build(window, cx))
        });
    row.child(
        div()
            .id("menu")
            .absolute()
            .right_1()
            .rounded_md()
            .bg(background)
            .opacity(0.)
            .group_hover("session", |style| style.opacity(1.))
            // Abrir el menú no debe abrir también el chat.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(menu),
    )
}

fn render_filter(
    id: (&'static str, usize),
    settings: &Settings,
    cx: &mut Context<Chat>,
) -> impl IntoElement + use<> {
    let chat = cx.entity().downgrade();
    let (group_by, sort_by, recent_days) = (settings.group_by, settings.sort_by, settings.recent_days);
    fn option(
        menu: PopupMenu,
        label: &'static str,
        checked: bool,
        chat: &WeakEntity<Chat>,
        change: impl Fn(&mut Settings) + 'static,
    ) -> PopupMenu {
        let chat = chat.clone();
        menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
            let _ = chat.update(cx, |chat, cx| chat.change_settings(&change, cx));
        }))
    }
    icon_button(id, IconName::ListFilter, icons::SMALL).tooltip("Agrupar, ordenar y filtrar").dropdown_menu(
        move |menu, window, cx| {
            let (groups, sorts, periods) = (chat.clone(), chat.clone(), chat.clone());
            menu.submenu("Agrupar por", window, cx, move |menu, _, _| {
                [("Carpeta", GroupBy::Folder), ("Fecha", GroupBy::Date), ("Sin agrupar", GroupBy::Nothing)]
                    .into_iter()
                    .fold(menu, |menu, (label, value)| {
                        option(menu, label, group_by == value, &groups, move |settings| {
                            settings.group_by = value
                        })
                    })
            })
            .submenu("Ordenar por", window, cx, move |menu, _, _| {
                [("Última actividad", SortBy::Updated), ("Nombre", SortBy::Title)].into_iter().fold(
                    menu,
                    |menu, (label, value)| {
                        option(menu, label, sort_by == value, &sorts, move |settings| {
                            settings.sort_by = value
                        })
                    },
                )
            })
            .submenu("Última actividad", window, cx, move |menu, _, _| {
                PERIODS.into_iter().fold(menu, |menu, (days, label)| {
                    option(menu, label, recent_days == days, &periods, move |settings| {
                        settings.recent_days = days;
                    })
                })
            })
        },
    )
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
