//! La conversación: mensajes, actividad de las herramientas y archivos modificados.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use claulite_core::{
    activity::{self, FileChange, LineKind, Patch, Picture, ToolCall, ToolState},
    plan::{Plan, StepState},
    time::{self, Timestamp},
};
use gpui_kit::{
    component::{Icon, Sizable as _, clipboard::Clipboard, h_flex, text::TextView, v_flex},
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    icons::{self, IconName, icon},
    live::{self, Placement},
    palette,
};

/// Archivos que se ven de una respuesta antes de pulsar «Mostrar más».
const VISIBLE_FILES: usize = 3;
/// Miniaturas junto a una tanda de herramientas.
const VISIBLE_THUMBNAILS: usize = 4;

pub enum Entry {
    User {
        text: SharedString,
        pictures: Vec<Arc<Image>>,
        at: Option<Timestamp>,
    },
    Assistant(String),
    /// Final de una respuesta: cuándo llegó y un botón para copiarla.
    Footer {
        text: SharedString,
        at: Option<Timestamp>,
    },
    Activity(Activity),
    /// Pasos de un encargo terminado.
    Plan {
        plan: Plan,
        open: bool,
    },
    Changes {
        files: Vec<FileChange>,
        open: bool,
    },
    Notice {
        text: SharedString,
        is_error: bool,
    },
}

/// Lo que Claude hace en este momento.
pub struct Live {
    pub text: String,
    pub elapsed: Duration,
    pub placement: Placement,
}

/// Herramientas usadas seguidas, sin texto entre medias.
#[derive(Default)]
pub struct Activity {
    pub calls: Vec<ToolCall>,
    pub pictures: Vec<Arc<Image>>,
    open: bool,
    open_calls: HashSet<usize>,
}

impl Activity {
    pub fn push(&mut self, mut call: ToolCall) {
        self.take_pictures(&mut call);
        self.calls.push(call);
    }

    /// Las imágenes se guardan una sola vez, ya en el formato de la interfaz.
    fn take_pictures(&mut self, call: &mut ToolCall) {
        self.pictures.extend(std::mem::take(&mut call.pictures).into_iter().filter_map(to_image));
    }

    pub fn has(&self, id: &str) -> bool {
        self.calls.iter().any(|call| call.id == id)
    }

    pub fn finish(&mut self, result: activity::ToolResult) {
        if let Some(index) = self.calls.iter().position(|call| call.id == result.id) {
            let mut call = self.calls.remove(index);
            call.finish(result);
            self.take_pictures(&mut call);
            self.calls.insert(index, call);
        }
    }

    pub fn toggle(&mut self, call: Option<usize>) {
        match call {
            None => self.open = !self.open,
            Some(index) => {
                if !self.open_calls.remove(&index) {
                    self.open_calls.insert(index);
                }
            }
        }
    }
}

pub fn to_image(picture: Picture) -> Option<Arc<Image>> {
    Some(Arc::new(Image::from_bytes(ImageFormat::from_mime_type(&picture.mime)?, picture.bytes)))
}

/// Ruta corta: relativa a la carpeta del chat si está dentro.
pub fn short_path(path: &Path, folder: Option<&Path>) -> String {
    folder.and_then(|folder| path.strip_prefix(folder).ok()).unwrap_or(path).display().to_string()
}

pub fn added(count: usize) -> Option<Div> {
    (count > 0).then(|| div().text_color(rgb(palette::ADDED)).child(format!("+{count}")))
}

pub fn removed(count: usize) -> Option<Div> {
    (count > 0).then(|| div().text_color(rgb(palette::REMOVED)).child(format!("−{count}")))
}

fn chevron(open: bool) -> Icon {
    Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall()
}

/// Que la rueda no mueva también la conversación al desplazar un recuadro interior.
fn contain_scroll<E: InteractiveElement>(element: E) -> E {
    element.on_scroll(|_, _, cx| cx.stop_propagation())
}

/// Texto de Claude con Markdown. Los enlaces a archivos se abren en el panel.
pub fn markdown(id: impl Into<ElementId>, text: impl Into<SharedString>, chat: &Entity<Chat>) -> TextView {
    let chat = chat.downgrade();
    TextView::markdown(id, text)
        .selectable(true)
        // Una imagen remota podría enviar datos fuera al cargarse: solo se admiten las incrustadas.
        .image_source(|uri| {
            if uri.starts_with("data:") {
                uri.clone().into()
            } else {
                SharedUri::from("https://blocked.invalid/").into()
            }
        })
        .on_link_click(move |url, _, window, cx| {
            let url = url.to_string();
            let _ = chat.update(cx, |chat, cx| chat.open_link(&url, window, cx));
        })
}

pub fn render(index: usize, entry: &Entry, folder: Option<&PathBuf>, chat: &Entity<Chat>) -> AnyElement {
    match entry {
        Entry::User { text, pictures, at } => v_flex()
            .group("message")
            .w_full()
            .pt_4()
            .items_end()
            .gap_2()
            .children(pictures.iter().enumerate().map(|(number, picture)| {
                thumbnail(("picture", index * 100 + number), picture, px(180.), px(480.), chat)
            }))
            .when(!text.is_empty(), |column| {
                column
                    .child(
                        div()
                            .max_w(relative(0.85))
                            .px_4()
                            .py(px(11.))
                            .rounded_xl()
                            .bg(rgb(palette::BUBBLE))
                            .child(text.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .opacity(0.)
                            .group_hover("message", |style| style.opacity(1.))
                            .children(time_label(*at))
                            .child(copy_button(("copy-message", index), text.clone())),
                    )
            })
            .into_any_element(),
        Entry::Assistant(text) => markdown(("message", index), text.clone(), chat).into_any_element(),
        Entry::Footer { text, at } => h_flex()
            .gap_1()
            .child(copy_button(("copy", index), text.clone()))
            .children(time_label(*at))
            .into_any_element(),
        Entry::Activity(activity) => render_activity(index, activity, None, chat).into_any_element(),
        Entry::Plan { plan, open } => render_finished_plan(index, plan, *open, chat).into_any_element(),
        Entry::Changes { files, open } => {
            render_changes(index, files, *open, folder, chat).into_any_element()
        }
        Entry::Notice { text, is_error } => div()
            .text_size(px(13.))
            .text_color(rgb(if *is_error { palette::REMOVED } else { palette::MUTED }))
            .child(text.clone())
            .into_any_element(),
    }
}

/// Lo que va siempre al final mientras Claude trabaja: los pasos del encargo y lo que hace ahora, con las
/// herramientas de la tanda en curso.
pub fn render_tail(
    plan: Option<&Plan>,
    live: &Live,
    activity: Option<(usize, &Activity)>,
    chat: &Entity<Chat>,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap_4()
        .children(plan.map(|plan| render_steps(plan, true)))
        .child(match activity {
            Some((index, activity)) => render_activity(index, activity, Some(live), chat).into_any_element(),
            None => h_flex()
                .w_full()
                .gap_2()
                .text_color(rgb(palette::MUTED))
                .children(render_live(live))
                .into_any_element(),
        })
        .into_any_element()
}

fn render_live(live: &Live) -> [AnyElement; 3] {
    // El texto queda a la altura del de los pasos.
    [
        div().pl(px(6.)).pr_2().child(live.placement.dots()).into_any_element(),
        live.placement.text(live.text.clone().into()).into_any_element(),
        div().flex_shrink_0().child(time::elapsed(live.elapsed)).into_any_element(),
    ]
}

/// Marca de un paso terminado.
fn done_mark() -> impl IntoElement {
    h_flex()
        .size(px(icons::SMALL))
        .justify_center()
        .rounded_full()
        .bg(rgb(palette::MUTED))
        .text_color(rgb(palette::BACKGROUND))
        .child(icon(IconName::Check, 10.))
}

/// El paso en curso solo gira mientras Claude trabaja.
fn render_steps(plan: &Plan, working: bool) -> Div {
    v_flex()
        .w_full()
        .px_3()
        .py_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(palette::BORDER))
        .when(!plan.intro.is_empty(), |card| {
            card.child(
                div().pb_1().font_weight(FontWeight::SEMIBOLD).child(SharedString::from(plan.intro.clone())),
            )
        })
        .children(plan.steps.iter().map(|step| {
            let active = working && step.state == StepState::Active;
            let mark = match step.state {
                _ if active => live::ring(icons::SMALL).into_any_element(),
                StepState::Done => done_mark().into_any_element(),
                _ => icon(IconName::CircleDashed, icons::SMALL).into_any_element(),
            };
            h_flex()
                .w_full()
                .items_start()
                .gap_2()
                .text_color(rgb(if active { palette::TEXT } else { palette::MUTED }))
                // A la altura de la primera línea, aunque el texto ocupe varias.
                .child(h_flex().h(px(21.)).flex_shrink_0().child(mark))
                .child(div().min_w_0().flex_1().child(SharedString::from(step.text.clone())))
        }))
}

fn render_finished_plan(
    index: usize,
    plan: &Plan,
    open: bool,
    chat: &Entity<Chat>,
) -> impl IntoElement + use<> {
    let chat = chat.clone();
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .id(("plan", index))
                .role(Role::Button)
                .aria_expanded(open)
                .w_full()
                .gap_2()
                .text_color(rgb(palette::MUTED))
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(palette::TEXT)))
                .child(plan.summary())
                .child(chevron(open))
                .on_click(move |_, _, cx| chat.update(cx, |chat, cx| chat.toggle_plan(index, cx))),
        )
        .when(open, |column| column.child(render_steps(plan, false)))
}

fn copy_button(id: (&'static str, usize), text: SharedString) -> impl IntoElement {
    Clipboard::new(id).tooltip("Copiar").value(text)
}

fn time_label(at: Option<Timestamp>) -> Option<Div> {
    let label = time::ago(at?);
    Some(div().text_size(px(12.)).text_color(rgb(palette::MUTED)).child(label))
}

fn thumbnail(
    id: (&'static str, usize),
    picture: &Arc<Image>,
    height: Pixels,
    max_width: Pixels,
    chat: &Entity<Chat>,
) -> impl IntoElement + use<> {
    let (chat, target) = (chat.clone(), picture.clone());
    div()
        .id(id)
        .role(Role::Button)
        .aria_label("Abrir imagen")
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|style| style.opacity(0.8))
        .child(img(picture.clone()).h(height).max_w(max_width).rounded_lg().object_fit(ObjectFit::Contain))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            chat.update(cx, |chat, cx| chat.open_picture(target.clone(), cx));
        })
}

/// Con `live` es la tanda en curso: dice lo que hace ahora en vez de resumir lo hecho.
fn render_activity(
    index: usize,
    activity: &Activity,
    live: Option<&Live>,
    chat: &Entity<Chat>,
) -> impl IntoElement + use<> {
    let files = activity::changes(activity.calls.iter());
    let (plus, minus) = files.iter().fold((0, 0), |sum, file| (sum.0 + file.added, sum.1 + file.removed));
    let toggle = chat.clone();
    let thumbnails: Vec<_> = activity
        .pictures
        .iter()
        .take(VISIBLE_THUMBNAILS)
        .enumerate()
        .map(|(number, picture)| {
            thumbnail(("thumbnail", index * 100 + number), picture, px(26.), px(44.), chat)
        })
        .collect();

    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .id(("activity", index))
                .role(Role::Button)
                .aria_expanded(activity.open)
                .w_full()
                .gap_2()
                .text_size(px(14.))
                .text_color(rgb(palette::MUTED))
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(palette::TEXT)))
                .map(|row| match live {
                    Some(live) => row.children(render_live(live)),
                    None => row.child(div().min_w_0().truncate().child(activity::summary(&activity.calls))),
                })
                .children(added(plus))
                .children(removed(minus))
                .child(chevron(activity.open))
                .child(div().flex_1())
                .children(thumbnails)
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |chat, cx| chat.toggle_activity(index, None, cx))
                }),
        )
        .when(activity.open, |column| {
            let last = activity.calls.len().saturating_sub(1);
            column.child(
                v_flex()
                    .w_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(palette::BORDER))
                    .overflow_hidden()
                    .children(activity.calls.iter().enumerate().map(|(number, call)| {
                        let open = activity.open_calls.contains(&number);
                        render_call(index, number, call, open, live.is_some(), chat)
                            .when(number != last, |row| row.border_b_1().border_color(rgb(palette::BORDER)))
                    })),
            )
        })
}

fn render_call(
    index: usize,
    number: usize,
    call: &ToolCall,
    open: bool,
    live: bool,
    chat: &Entity<Chat>,
) -> Div {
    let toggle = chat.clone();
    let id = |name: &str| SharedString::from(format!("{name}-{index}-{number}"));
    let (plus, minus) =
        call.patches.iter().fold((0, 0), |sum, patch| (sum.0 + patch.added, sum.1 + patch.removed));
    v_flex()
        .w_full()
        .child(
            h_flex()
                .id(id("call"))
                .role(Role::Button)
                .aria_expanded(open)
                .px_3()
                .py(px(6.))
                .gap_2()
                .text_size(px(13.))
                .text_color(rgb(palette::MUTED))
                .cursor_pointer()
                .hover(|style| style.text_color(rgb(palette::TEXT)))
                .child(div().min_w_0().truncate().child(call.title()))
                .children(added(plus))
                .children(removed(minus))
                .when(call.state == ToolState::Failed, |row| {
                    row.child(div().text_color(rgb(palette::REMOVED)).child("Falló"))
                })
                .when(live && call.state == ToolState::Running, |row| row.child(live::ring(12.)))
                .child(chevron(open))
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |chat, cx| chat.toggle_activity(index, Some(number), cx));
                }),
        )
        .when(open, |column| {
            let request = call.request();
            column.child(
                v_flex()
                    .w_full()
                    .px_3()
                    .pb_3()
                    .gap_2()
                    .font_family(palette::MONO)
                    .text_size(px(12.5))
                    .when(!request.is_empty(), |body| {
                        body.child(
                            contain_scroll(div().id(id("request")))
                                .p_2()
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .rounded_md()
                                .bg(rgb(palette::CODE))
                                .child(SharedString::from(request)),
                        )
                    })
                    // En una edición sobra lo que dice la herramienta; en un comando, su resultado va primero.
                    .when(!call.output.is_empty() && (call.is_command() || call.patches.is_empty()), |body| {
                        body.child(
                            contain_scroll(div().id(id("output")))
                                .px_2()
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .text_color(rgb(palette::MUTED))
                                .child(SharedString::from(call.output.clone())),
                        )
                    })
                    .children(call.patches.iter().enumerate().map(|(position, patch)| {
                        let id = SharedString::from(format!("patch-{index}-{number}-{position}"));
                        v_flex()
                            .w_full()
                            .gap_1()
                            .when(call.is_command(), |block| block.child(patch_title(patch)))
                            .when(!patch.lines.is_empty(), |block| block.child(render_patch(id, patch)))
                    })),
            )
        })
}

/// Archivo que cambió un comando: el comando puede no nombrarlo.
fn patch_title(patch: &Patch) -> Div {
    h_flex()
        .gap_2()
        .child(activity::file_name(&patch.path))
        .children(added(patch.added))
        .children(removed(patch.removed))
}

fn render_patch(id: SharedString, patch: &Patch) -> impl IntoElement + use<> {
    let hidden = (patch.added + patch.removed)
        .saturating_sub(patch.lines.iter().filter(|(kind, _)| *kind != LineKind::Context).count());
    contain_scroll(v_flex().id(id))
        .max_h(px(320.))
        .overflow_y_scroll()
        .rounded_md()
        .bg(rgb(palette::CODE))
        .py_1()
        .children(patch.lines.iter().map(|(kind, text)| {
            let (sign, color, background) = match kind {
                LineKind::Added => ("+", palette::ADDED, Some(palette::ADDED_BACKGROUND)),
                LineKind::Removed => ("−", palette::REMOVED, Some(palette::REMOVED_BACKGROUND)),
                LineKind::Context => (" ", palette::MUTED, None),
            };
            h_flex()
                .w_full()
                .items_start()
                .px_2()
                .gap_2()
                .flex_shrink_0()
                .when_some(background, |row, background| row.bg(rgb(background)))
                .child(div().w(px(8.)).flex_shrink_0().text_color(rgb(color)).child(sign))
                .child(div().min_w_0().flex_1().child(SharedString::from(text.clone())))
        }))
        .when(hidden > 0, |lines| {
            lines.child(
                div()
                    .px_2()
                    .text_color(rgb(palette::MUTED))
                    .child(format!("… y {hidden} líneas cambiadas más")),
            )
        })
}

/// Las mismas letras que usa Git: A, añadido; D, borrado.
fn file_state(file: &FileChange) -> Option<Div> {
    let (letter, color) = match (file.deleted, file.created) {
        (true, _) => ("D", palette::REMOVED),
        (_, true) => ("A", palette::ADDED),
        _ => return None,
    };
    Some(div().text_color(rgb(color)).child(letter))
}

fn render_changes(
    index: usize,
    files: &[FileChange],
    open: bool,
    folder: Option<&PathBuf>,
    chat: &Entity<Chat>,
) -> impl IntoElement + use<> {
    let (plus, minus) = files.iter().fold((0, 0), |sum, file| (sum.0 + file.added, sum.1 + file.removed));
    let visible = if open { files.len() } else { files.len().min(VISIBLE_FILES) };
    let hidden = files.len() - visible;
    let title = match files.len() {
        1 => "Se ha modificado un archivo".to_string(),
        count => format!("Se han modificado {count} archivos"),
    };
    let (show_diff, show_more) = (chat.clone(), chat.clone());
    let row = |id: SharedString| {
        h_flex()
            .id(id)
            .role(Role::Button)
            .w_full()
            .px_2()
            .h(px(28.))
            .px_3()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(palette::HOVER)))
    };
    // La carpeta solo hace falta para distinguir archivos con el mismo nombre.
    let repeated = |file: &FileChange| {
        let name = activity::file_name(&file.path);
        files.iter().filter(|other| activity::file_name(&other.path) == name).count() > 1
    };
    v_flex()
        .w_full()
        .p_1()
        .rounded_lg()
        .border_1()
        .border_color(rgb(palette::BORDER))
        .text_size(px(14.))
        .child(
            row(format!("changes-{index}").into())
                .h(px(32.))
                .child(title)
                .children(added(plus))
                .children(removed(minus))
                .on_click(move |_, window, cx| {
                    show_diff.update(cx, |chat, cx| chat.open_changes(window, cx));
                }),
        )
        .children(files.iter().take(visible).enumerate().map(|(number, file)| {
            let (chat, path) = (chat.clone(), file.path.clone());
            let parent = Path::new(&short_path(&file.path, folder.map(PathBuf::as_path)))
                .parent()
                .map(|parent| parent.display().to_string())
                .unwrap_or_default();
            row(format!("changed-{index}-{number}").into())
                .child(icon(IconName::File, icons::SMALL).text_color(rgb(palette::MUTED)))
                .child(div().flex_shrink_0().child(activity::file_name(&file.path)))
                .when(repeated(file), |row| {
                    row.child(div().min_w_0().truncate().text_color(rgb(palette::MUTED)).child(parent))
                })
                .children(file_state(file))
                .child(div().flex_1())
                .children(added(file.added))
                .children(removed(file.removed))
                .on_click(move |_, window, cx| {
                    chat.update(cx, |chat, cx| chat.open_file(path.clone(), window, cx));
                })
        }))
        .when(hidden > 0, |card| {
            card.child(
                row(format!("more-files-{index}").into())
                    .text_color(rgb(palette::MUTED))
                    .child(format!("Mostrar {hidden} más"))
                    .on_click(move |_, _, cx| {
                        show_more.update(cx, |chat, cx| chat.show_all_files(index, cx))
                    }),
            )
        })
}
