//! Columna de detalles: dónde trabaja Claude y qué ha modificado en este chat.

use std::path::PathBuf;

use agent_lite_core::activity::{FileChange, file_name};
use gpui_kit::{
    component::{h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    icons::{self, IconName},
    palette, sidebar,
    transcript::{added, removed},
};

pub const WIDTH: f32 = 300.;
const MAX_FILES: usize = 12;

pub struct Details {
    pub folder: Option<PathBuf>,
    pub extra_folders: Vec<PathBuf>,
    pub branch: Option<SharedString>,
    /// Líneas añadidas y quitadas sin confirmar.
    pub uncommitted: (usize, usize),
    /// `CLAUDE.md` de la carpeta y la memoria de Claude sobre ella, si existen.
    pub instructions: Option<PathBuf>,
    pub memory: Option<PathBuf>,
    pub files: Vec<FileChange>,
}

fn row(id: impl Into<ElementId>, icon: IconName) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(px(32.))
        .px_2()
        .gap_2()
        .rounded_md()
        .child(icons::icon(icon, icons::MEDIUM).text_color(rgb(palette::MUTED)))
}

fn open(
    path: PathBuf,
    cx: &mut Context<Chat>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
    let chat = cx.entity();
    move |_, window, cx| chat.update(cx, |chat, cx| chat.open_file(path.clone(), window, cx))
}

fn separator() -> Div {
    div().mx_2().mt_3().h(px(1.)).flex_shrink_0().bg(rgb(palette::BORDER))
}

fn heading(text: &'static str) -> Div {
    div().px_2().pt_3().pb_1().text_size(px(13.)).text_color(rgb(palette::MUTED)).child(text)
}

pub fn render(details: Details, cx: &mut Context<Chat>) -> impl IntoElement + use<> {
    let clickable = |row: Stateful<Div>| {
        row.role(Role::Button).cursor_pointer().hover(|style| style.bg(rgb(palette::HOVER)))
    };
    let document =
        |id: &'static str, icon, label: &'static str, path: Option<PathBuf>, cx: &mut Context<Chat>| {
            let row = row(id, icon).child(label);
            match path {
                Some(path) => clickable(row).on_click(open(path, cx)),
                None => row
                    .text_color(rgb(palette::MUTED))
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).child("No hay")),
            }
        };
    let folders: Vec<_> = details
        .folder
        .iter()
        .chain(&details.extra_folders)
        .enumerate()
        .map(|(index, folder)| {
            let target = folder.clone();
            clickable(row(("details-folder", index), IconName::Folder))
                .child(div().flex_shrink_0().child(sidebar::folder_name(folder)))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(palette::MUTED))
                        .child(format!("· {}", folder.display())),
                )
                .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&target)))
        })
        .collect();
    let hidden = details.files.len().saturating_sub(MAX_FILES);
    let files: Vec<_> = details
        .files
        .iter()
        .take(MAX_FILES)
        .enumerate()
        .map(|(index, file)| {
            clickable(row(("details-file", index), IconName::File))
                .child(div().min_w_0().truncate().child(file_name(&file.path)))
                .child(div().flex_1())
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .text_size(px(12.))
                        .children(added(file.added))
                        .children(removed(file.removed)),
                )
                .on_click(open(file.path.clone(), cx))
        })
        .collect();

    v_flex()
        .id("details")
        .w(px(WIDTH))
        .h_full()
        .flex_shrink_0()
        .px_2()
        .pb_4()
        .border_l_1()
        .border_color(rgb(palette::BORDER))
        .text_size(px(14.))
        .overflow_y_scroll()
        .child(heading("Entorno"))
        .children(folders)
        .children(details.branch.map(|branch| {
            row("details-branch", IconName::GitBranch).child(div().min_w_0().truncate().child(branch))
        }))
        .child(document(
            "details-instructions",
            IconName::StickyNote,
            "Instrucciones",
            details.instructions,
            cx,
        ))
        .child(document("details-memory", IconName::Brain, "Memoria", details.memory, cx))
        .when(details.uncommitted != (0, 0), |column| {
            let (plus, minus) = details.uncommitted;
            column.child(separator()).child(heading("Cambios")).child(
                clickable(row("details-changes", IconName::Diff))
                    .children(added(plus))
                    .children(removed(minus))
                    .on_click(cx.listener(|chat, _, window, cx| chat.open_changes(window, cx))),
            )
        })
        .when(!files.is_empty(), |column| {
            column
                .child(separator())
                .child(heading("Archivos de este chat"))
                .children(files)
                .when(hidden > 0, |column| column.child(heading_more(hidden)))
        })
}

fn heading_more(hidden: usize) -> Div {
    div().px_2().text_size(px(12.)).text_color(rgb(palette::MUTED)).child(format!("y {hidden} más"))
}
