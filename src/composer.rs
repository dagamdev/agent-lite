//! Cuadro de mensaje: adjuntos, comandos, modelo, esfuerzo, modo de permisos y contexto.

use std::{path::PathBuf, sync::Arc};

use claulite_core::{
    activity::Picture,
    info::{Applied, Command, ContextPart, ContextUsage, Info, Model, PartKind},
    search,
};
use gpui_kit::{
    component::{
        Sizable as _,
        button::ButtonVariants as _,
        h_flex,
        input::{Escape, MoveDown, MoveUp, Textarea, TextareaState},
        popover::Popover,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    icons::{self, ButtonExt as _, IconName, button, icon, icon_button},
    menu::{Item, Kind, Menu, Row},
    palette, sidebar, usage_meter,
};

/// Modos de permisos que se ofrecen. Falta a propósito el que se los salta todos.
pub const MODES: [(&str, &str, &str); 4] = [
    ("default", "Manual", "Pregunta antes de editar o ejecutar"),
    ("acceptEdits", "Aceptar ediciones", "Edita sin preguntar; los comandos, no"),
    ("plan", "Plan", "Explora y propone un plan antes de cambiar nada"),
    ("auto", "Automático", "Claude decide qué necesita tu permiso"),
];

/// Tamaño máximo de una imagen o un PDF.
const MAX_ATTACHMENT: u64 = 5 * 1024 * 1024;
/// Carpetas recientes que se ven sin abrir la lista completa.
const RECENT_FOLDERS: usize = 3;

pub enum Attachment {
    Picture { name: SharedString, image: Arc<Image> },
    Pdf { name: SharedString, bytes: Vec<u8> },
}

/// Mensaje a medio escribir.
#[derive(Default)]
pub struct Draft {
    pub text: SharedString,
    pub attachments: Vec<Attachment>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

pub struct Composer {
    pub input: Entity<TextareaState>,
    pub attachments: Vec<Attachment>,
    pub menu: Menu,
    /// Comando resaltado en la lista.
    selected: usize,
    /// La lista se cerró con Esc; vuelve al cambiar el texto.
    dismissed: bool,
    commands_scroll: ScrollHandle,
}

/// Opciones de un chat. Cada uno tiene las suyas, porque puede haber varios en marcha.
#[derive(Clone)]
pub struct Setup {
    pub extra_folders: Vec<PathBuf>,
    pub info: Arc<Info>,
    /// Modelo y esfuerzo que dice usar Claude Code.
    pub applied: Applied,
    /// Esfuerzo que usa Claude Code si no se elige ninguno.
    pub default_effort: Option<String>,
    /// Modelo y esfuerzo elegidos en la ventana.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: String,
    pub context: Option<ContextUsage>,
    /// Se está calculando el de un chat guardado.
    pub context_loading: bool,
}

/// Cambia todo el texto y deja el cursor al final: un campo de varias líneas lo pondría al principio.
pub fn replace_text(
    input: &mut TextareaState,
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let text = text.into();
    let end = text.len();
    input.set_value(text, window, cx);
    input.set_selected_range(end..end, cx);
}

pub fn effort_label(effort: &str) -> &str {
    match effort {
        "low" => "Bajo",
        "medium" => "Medio",
        "high" => "Alto",
        "xhigh" => "Extra",
        "max" => "Máx",
        other => other,
    }
}

pub fn mode_label(mode: &str) -> &str {
    MODES.iter().find(|(value, ..)| *value == mode).map_or(mode, |(_, label, _)| label)
}

/// «12,3 mil» o «1 M», para que quepa.
fn tokens(count: u64) -> String {
    let (value, unit) = match count {
        0..1_000 => return count.to_string(),
        1_000..1_000_000 => (count as f64 / 1e3, "mil"),
        _ => (count as f64 / 1e6, "M"),
    };
    format!("{value:.1} {unit}").replace(".0 ", " ").replace('.', ",")
}

fn context_label<'a>(id: &str, name: &'a str) -> &'a str {
    match id {
        "messages" => "Mensajes",
        "system_prompt" => "Prompt del sistema",
        "system_tools" => "Herramientas del sistema",
        "mcp_tools" => "Herramientas MCP",
        "mcp_instructions" => "Instrucciones de servidores MCP",
        "custom_agents" => "Agentes",
        "memory_files" => "Archivos de memoria",
        "skills" => "Skills",
        "autocompact_buffer" | "compact_buffer" => "Reserva para compactar",
        "free_space" => "Espacio libre",
        "system_tools_deferred" => "Herramientas del sistema (diferidas)",
        "mcp_tools_deferred" => "Herramientas MCP (diferidas)",
        _ => name,
    }
}

/// Color de cada parte. Las herramientas conservan el suyo aunque cambie el orden.
fn context_color(part: &ContextPart) -> u32 {
    match (part.kind, part.id.as_str()) {
        (PartKind::Free, _) => palette::CONTEXT_FREE,
        (PartKind::Buffer | PartKind::Deferred, _) => palette::CONTEXT_BUFFER,
        (_, "messages") => palette::CONTEXT[0],
        (_, "system_tools") => palette::CONTEXT[1],
        (_, "mcp_tools") => palette::CONTEXT[2],
        _ => palette::CONTEXT_OTHER,
    }
}

fn render_context_parts(context: &ContextUsage) -> Div {
    let share = |tokens: u64| tokens as f32 / context.limit.max(1) as f32;
    let muted = || div().text_color(rgb(palette::MUTED));
    let row = |part: &ContextPart| {
        let color = rgb(context_color(part));
        h_flex()
            .h(px(24.))
            .gap_3()
            .child(div().size(px(10.)).flex_shrink_0().rounded(px(2.)).bg(color))
            .child(
                muted().flex_1().min_w_0().truncate().child(context_label(&part.id, &part.name).to_string()),
            )
            .child(muted().child(tokens(part.tokens)))
            .child(h_flex().w(px(48.)).justify_end().child(if part.kind == PartKind::Deferred {
                "—".to_string()
            } else {
                format!("{:.1} %", share(part.tokens) * 100.).replace('.', ",")
            }))
    };
    let (deferred, counted): (Vec<_>, Vec<_>) =
        context.parts.iter().partition(|part| part.kind == PartKind::Deferred);
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .child(format!("{:.0} % usado", context.percent()))
                .child(muted().child(format!("{} / {}", tokens(context.used), tokens(context.limit)))),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(palette::CONTEXT_FREE))
                .children(
                    counted.iter().filter(|part| part.kind != PartKind::Free).map(|part| {
                        div().h_full().w(relative(share(part.tokens))).bg(rgb(context_color(part)))
                    }),
                ),
        )
        .child(v_flex().children(counted.iter().map(|part| row(part))))
        .when(!deferred.is_empty(), |panel| {
            panel.child(v_flex().children(deferred.iter().map(|part| row(part))))
        })
}

/// Modos de permisos, con lo que hace cada uno.
fn mode_rows(current: &str) -> Vec<Row> {
    MODES
        .into_iter()
        .map(|(value, label, detail)| {
            Item::run(label, move |chat, _, cx| chat.set_mode(value.to_string(), cx))
                .detail(detail)
                .checked(current == value)
                .into()
        })
        .collect()
}

impl Setup {
    /// Para un chat nuevo. El permiso para trabajar sin preguntar se da a un chat, no a todos: el modo es siempre el
    /// manual.
    pub fn new(model: Option<String>, effort: Option<String>) -> Self {
        Self {
            extra_folders: Vec::new(),
            info: Arc::default(),
            applied: Applied::default(),
            default_effort: None,
            model,
            effort,
            mode: MODES[0].0.into(),
            context: None,
            context_loading: false,
        }
    }

    fn model_name(&self) -> SharedString {
        match (self.current_model(), &self.model) {
            (Some(model), _) => model.name.clone().into(),
            (None, Some(value)) => value.clone().into(),
            (None, None) if self.applied.model.is_empty() => "Modelo".into(),
            (None, None) => self.applied.model.clone().into(),
        }
    }

    fn effort(&self) -> Option<&str> {
        self.effort.as_deref().or(self.applied.effort.as_deref())
    }

    /// Modelo elegido o, si no hay, el que usa Claude Code. `default` es otro nombre de uno de la lista.
    fn current_model(&self) -> Option<&Model> {
        let models = &self.info.models;
        let chosen = self.model.as_ref().and_then(|value| models.iter().find(|model| model.value == *value));
        let resolved = chosen.map_or(self.applied.model.as_str(), |model| &model.resolved);
        let resolved = resolved.split('[').next().unwrap_or_default();
        models.iter().find(|model| model.resolved == resolved && model.value != "default")
    }

    fn model_rows(&self, centered: bool) -> Vec<Row> {
        let current = self.current_model().map(|model| model.value.as_str());
        let (secondary, main): (Vec<_>, Vec<_>) = self
            .info
            .models
            .iter()
            .filter(|model| model.value != "default")
            .partition(|model| model.secondary);
        let item = |model: &Model| {
            let value = model.value.clone();
            Item::run(model.name.clone(), move |chat, _, cx| chat.set_model(Some(value.clone()), cx))
                .checked(current == Some(model.value.as_str()))
        };
        let mut rows: Vec<Row> = Vec::new();
        if centered {
            rows.push(Row::Heading("Modelo".into()));
        }
        // El número elige el modelo con el teclado; el que ya está en uso lleva la marca en su lugar.
        rows.extend(main.iter().enumerate().map(|(index, model)| {
            let item = item(model);
            let in_use = current == Some(model.value.as_str());
            Row::Item(if in_use { item } else { item.hint((index + 1).to_string()) })
        }));
        if let Some(model) = self.current_model().filter(|model| !model.efforts.is_empty()) {
            rows.push(Row::Separator);
            let open = Item::open("Esfuerzo", 318., self.effort_rows(model));
            rows.push(Row::Item(match self.effort() {
                Some(effort) => open.hint(effort_label(effort).to_string()),
                None => open,
            }));
        }
        if !secondary.is_empty() {
            rows.push(Row::Separator);
            let models = secondary.iter().map(|model| Row::Item(item(model))).collect();
            rows.push(Item::open("Más modelos", 200., models).into());
        }
        rows
    }

    fn effort_rows(&self, model: &Model) -> Vec<Row> {
        let note = "Un mayor esfuerzo significa respuestas más completas, pero lleva más tiempo y consume tus \
                    límites más rápido.";
        std::iter::once(Row::Note(note.into()))
            .chain(model.efforts.iter().map(|effort| {
                let value = effort.clone();
                let item = Item::run(effort_label(effort).to_string(), move |chat, _, cx| {
                    chat.set_effort(value.clone(), cx);
                })
                .checked(self.effort() == Some(effort));
                Row::Item(match effort.as_str() {
                    "max" => item.badge("Uso de 5× o más", true),
                    effort if self.default_effort.as_deref() == Some(effort) => {
                        item.badge("Predeterminado", false)
                    }
                    _ => item,
                })
            }))
            .collect()
    }

    fn render_context(&self, chat: &WeakEntity<Chat>) -> impl IntoElement + use<> {
        let (context, loading) = (self.context.clone(), self.context_loading);
        let percent = context.as_ref().map_or(0., ContextUsage::percent);
        let chat = chat.clone();
        let pill = div().w(px(24.)).h(px(10.)).p(px(2.)).rounded_full().bg(rgb(palette::SELECTED)).child(
            div()
                .h_full()
                .rounded_full()
                .bg(rgb(usage_meter::colors(percent).0))
                .w(relative(percent / 100.))
                // Que un chat corto no parezca vacío.
                .when(percent > 0., |bar| bar.min_w(px(6.))),
        );
        let hint = match (&context, loading) {
            (_, true) => "Calculando el contexto…".to_string(),
            (Some(_), _) => format!("Contexto: {percent:.0} % usado"),
            (None, _) => "Contexto".to_string(),
        };
        Popover::new("context")
            .anchor(Anchor::BottomRight)
            .trigger(button("context-button").ghost().small().tooltip(hint).child(pill))
            .on_open_change(move |open, _, cx| {
                if *open {
                    let _ = chat.update(cx, |chat, cx| chat.refresh_context(cx));
                }
            })
            .content(move |_, _, _| {
                v_flex()
                    .w(px(330.))
                    .gap_3()
                    .text_size(px(13.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Contexto"))
                    .map(|panel| match &context {
                        Some(context) => panel.child(render_context_parts(context)),
                        None => panel.child(div().text_color(rgb(palette::MUTED)).child(if loading {
                            "Calculando…"
                        } else {
                            "No se pudo calcular. Vuelve a abrirlo para intentarlo otra vez."
                        })),
                    })
            })
    }
}

impl Composer {
    pub fn new(input: Entity<TextareaState>, menu: Menu) -> Self {
        Self {
            input,
            attachments: Vec::new(),
            menu,
            selected: 0,
            dismissed: false,
            commands_scroll: ScrollHandle::new(),
        }
    }

    /// Imágenes y PDF del mensaje, listos para enviar.
    pub fn pictures(&self) -> Vec<Picture> {
        self.attachments
            .iter()
            .map(|attachment| match attachment {
                Attachment::Picture { image, .. } => {
                    Picture { mime: image.format().mime_type().into(), bytes: image.bytes().to_vec() }
                }
                Attachment::Pdf { bytes, .. } => {
                    Picture { mime: "application/pdf".into(), bytes: bytes.clone() }
                }
            })
            .collect()
    }

    /// Lee una imagen o un PDF. Devuelve `None` si es otro tipo de archivo, que se menciona por su ruta.
    pub fn read_attachment(path: &std::path::Path) -> Option<Result<Attachment, String>> {
        let extension = path.extension()?.to_str()?.to_lowercase();
        let format = match extension.as_str() {
            "png" => Some(ImageFormat::Png),
            "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
            "webp" => Some(ImageFormat::Webp),
            "gif" => Some(ImageFormat::Gif),
            "pdf" => None,
            _ => return None,
        };
        let name = SharedString::from(path.file_name()?.to_string_lossy().into_owned());
        let too_big = path.metadata().is_ok_and(|data| data.len() > MAX_ATTACHMENT);
        if too_big {
            return Some(Err(format!("{name} pesa más de 5 MB y no se puede adjuntar.")));
        }
        Some(match (std::fs::read(path), format) {
            (Ok(bytes), Some(format)) => {
                Ok(Attachment::Picture { name, image: Arc::new(Image::from_bytes(format, bytes)) })
            }
            (Ok(bytes), None) => Ok(Attachment::Pdf { name, bytes }),
            (Err(error), _) => Err(format!("No pude leer {name}: {error}")),
        })
    }

    /// Comandos que encajan con lo escrito; vacío si no se está escribiendo uno.
    pub fn commands(&self, info: &Info, cx: &App) -> Vec<Command> {
        let text = self.input.read(cx).value();
        let Some(query) = text.strip_prefix('/').filter(|query| !query.contains(char::is_whitespace)) else {
            return Vec::new();
        };
        if self.dismissed {
            return Vec::new();
        }
        let query = search::fold(query);
        let mut found: Vec<_> =
            info.commands.iter().filter(|command| search::fold(&command.name).contains(&query)).collect();
        // Primero los que empiezan por lo escrito.
        found.sort_by_key(|command| !search::fold(&command.name).starts_with(&query));
        found.into_iter().cloned().collect()
    }

    pub fn text_changed(&mut self) {
        self.selected = 0;
        self.dismissed = false;
        self.commands_scroll.scroll_to_item(0);
    }

    fn move_selection(&mut self, step: isize, count: usize) {
        self.selected = (self.selected as isize + step).rem_euclid(count as isize) as usize;
        self.commands_scroll.scroll_to_item(self.selected);
    }

    pub fn selected_command(&self, info: &Info, cx: &App) -> Option<Command> {
        self.commands(info, cx).into_iter().nth(self.selected)
    }

    pub fn accept_command(&mut self, name: &str, window: &mut Window, cx: &mut Context<Chat>) {
        let text = format!("/{name} ");
        self.input.update(cx, |input, cx| {
            replace_text(input, text, window, cx);
            input.focus(window, cx);
        });
    }

    fn render_commands(&self, info: &Info, cx: &mut Context<Chat>) -> Option<AnyElement> {
        let commands = self.commands(info, cx);
        if commands.is_empty() {
            return None;
        }
        let list = v_flex()
            .id("commands")
            .occlude()
            .absolute()
            .bottom_full()
            .left_0()
            .mb_2()
            .w_full()
            .max_h(px(300.))
            .p_1()
            .overflow_y_scroll()
            .track_scroll(&self.commands_scroll)
            .rounded_xl()
            .border_1()
            .border_color(rgb(palette::SELECTED))
            .bg(rgb(palette::SURFACE))
            .shadow_lg()
            .text_size(px(14.))
            .children(commands.into_iter().enumerate().map(|(index, command)| {
                let name = command.name.clone();
                h_flex()
                    .id(("command", index))
                    .role(Role::Button)
                    .flex_shrink_0()
                    .h(px(30.))
                    .px_2()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(index == self.selected, |row| row.bg(rgb(palette::SELECTED)))
                    .hover(|style| style.bg(rgb(palette::SELECTED)))
                    .child(div().flex_shrink_0().child(format!("/{}", command.name)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(rgb(palette::MUTED))
                            .child(command.description.lines().next().unwrap_or_default().to_string()),
                    )
                    .on_click(cx.listener(move |chat, _, window, cx| {
                        chat.composer.accept_command(&name, window, cx);
                    }))
            }));
        Some(deferred(list).with_priority(1).into_any_element())
    }

    fn render_attachments(&self, extra_folders: &[PathBuf], cx: &mut Context<Chat>) -> Option<Div> {
        if self.attachments.is_empty() && extra_folders.is_empty() {
            return None;
        }
        let chip = || {
            h_flex()
                .h(px(40.))
                .px_2()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(palette::SELECTED))
                .text_size(px(13.))
        };
        let remove = |id: SharedString| icon_button(id, IconName::Close, icons::SMALL).tooltip("Quitar");
        let files = self.attachments.iter().enumerate().map(|(index, attachment)| {
            let (name, preview) = match attachment {
                Attachment::Picture { name, image } => {
                    (name, img(image.clone()).h(px(28.)).max_w(px(60.)).rounded_md().into_any_element())
                }
                Attachment::Pdf { name, .. } => {
                    (name, icon(IconName::FileText, icons::LARGE).into_any_element())
                }
            };
            chip()
                .child(preview)
                .child(div().max_w(px(160.)).truncate().child(name.clone()))
                .child(remove(format!("remove-file-{index}").into()).on_click(cx.listener(
                    move |chat, _, _, cx| {
                        chat.composer.attachments.remove(index);
                        cx.notify();
                    },
                )))
                .into_any_element()
        });
        let files: Vec<_> = files.collect();
        let folders = extra_folders.iter().enumerate().map(|(index, folder)| {
            chip()
                .child(icon(IconName::Folder, icons::MEDIUM))
                .child(sidebar::folder_name(folder))
                .child(
                    remove(format!("remove-folder-{index}").into())
                        .on_click(cx.listener(move |chat, _, _, cx| chat.remove_folder(index, cx))),
                )
                .into_any_element()
        });
        Some(h_flex().flex_wrap().gap_2().px_1().pt_1().children(files).children(folders.collect::<Vec<_>>()))
    }

    fn add_rows(mode: &str, can_compact: bool) -> Vec<Row> {
        vec![
            Item::run("Añadir archivos o fotos", |chat, window, cx| chat.pick_files(window, cx))
                .icon(IconName::Paperclip)
                .hint(if cfg!(target_os = "macos") { "⌘U" } else { "Ctrl+U" })
                .into(),
            Item::run("Añadir carpeta", |chat, window, cx| chat.pick_extra_folder(window, cx))
                .icon(IconName::Folder)
                .into(),
            Item::run("Comandos de barra", |chat, window, cx| chat.start_command(window, cx))
                .icon(IconName::SquareSlash)
                .into(),
            Item::run("Compactar conversación", |chat, window, cx| chat.compact(window, cx))
                .icon(IconName::FoldVertical)
                .disabled(!can_compact)
                .into(),
            Item::open("Modo de permisos", 300., mode_rows(mode))
                .icon(IconName::ShieldCheck)
                .hint(mode_label(mode).to_string())
                .into(),
        ]
    }

    /// Sin carpeta elegida, el chat empieza desde cero en una propia.
    pub fn folder_rows(&self, current: Option<&PathBuf>, recent: &[PathBuf], cx: &App) -> Vec<Row> {
        let item = |folder: &PathBuf| {
            let target = folder.clone();
            Item::run(sidebar::folder_name(folder), move |chat, window, cx| {
                chat.use_folder(Some(target.clone()), window, cx);
            })
            .icon(IconName::Folder)
            .checked(current.is_some_and(|current| sidebar::same_folder(current, folder)))
        };
        let scratch = Item::run("Empezar desde cero", |chat, window, cx| chat.use_folder(None, window, cx))
            .icon(IconName::SquarePen)
            .checked(current.is_none_or(|folder| sidebar::is_scratch(folder)));
        let open = Item::run("Abrir una carpeta", |chat, window, cx| chat.choose_folder(window, cx))
            .icon(IconName::FolderOpen);

        let query = search::fold(&self.menu.query(cx));
        let mut rows = vec![Row::Search];
        if !query.is_empty() {
            let found = recent.iter().filter(|folder| search::matches(&query, &folder.to_string_lossy()));
            rows.extend(found.map(|folder| Row::Item(item(folder))));
            if rows.len() == 1 {
                rows.push(Row::Note("Ninguna carpeta coincide".into()));
            }
            rows.push(Row::Separator);
            rows.push(open.into());
            return rows;
        }
        rows.push(Row::Heading("Recientes".into()));
        rows.push(scratch.into());
        rows.extend(recent.iter().take(RECENT_FOLDERS).map(|folder| Row::Item(item(folder))));
        rows.push(Row::Separator);
        if recent.len() > RECENT_FOLDERS {
            let all = recent.iter().map(|folder| Row::Item(item(folder))).collect();
            rows.push(Item::open("Carpetas", 280., all).icon(IconName::Folder).into());
        }
        rows.push(open.into());
        rows
    }

    fn render_add_menu(&self, state: &ComposerState, cx: &mut Context<Chat>) -> Div {
        let trigger = icon_button("add", IconName::Plus, icons::LARGE).tooltip("Añadir");
        let rows = || Self::add_rows(&state.setup.mode, state.can_compact);
        self.menu.host(Kind::Add, trigger, 286., false, false, rows, state.viewport, cx)
    }

    fn render_mode_menu(&self, state: &ComposerState, cx: &mut Context<Chat>) -> Div {
        let trigger = button("mode")
            .ghost()
            .small()
            .label(mode_label(&state.setup.mode).to_string())
            .tooltip("Modo de permisos");
        let rows = || mode_rows(&state.setup.mode);
        self.menu.host(Kind::Mode, trigger, 300., state.centered, false, rows, state.viewport, cx)
    }

    fn render_model_menu(&self, state: &ComposerState, cx: &mut Context<Chat>) -> Div {
        let setup = &state.setup;
        let has_effort = setup.current_model().is_some_and(|model| !model.efforts.is_empty());
        let effort = setup.effort().filter(|_| has_effort).map(effort_label);
        let trigger = button("model")
            .ghost()
            .small()
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(setup.model_name())
                    .children(
                        effort.map(|effort| div().text_color(rgb(palette::MUTED)).child(effort.to_string())),
                    )
                    .when(state.centered, |label| label.child(icon(IconName::ChevronDown, icons::SMALL))),
            )
            .tooltip("Modelo y esfuerzo")
            .enabled(!setup.info.models.is_empty());
        let rows = || setup.model_rows(state.centered);
        self.menu.host(Kind::Model, trigger, 286., state.centered, true, rows, state.viewport, cx)
    }

    fn render_folder_menu(&self, state: &ComposerState, cx: &mut Context<Chat>) -> Div {
        let (name, label) = match &state.folder {
            Some(folder) => (IconName::Folder, sidebar::folder_name(folder)),
            None => (IconName::SquarePen, "Empezar desde cero".into()),
        };
        let trigger = button("folder").ghost().small().child(
            h_flex()
                .gap(px(6.))
                .child(icon(name, icons::SMALL))
                .child(div().max_w(px(220.)).truncate().child(label))
                .when(state.centered, |label| label.child(icon(IconName::ChevronDown, icons::SMALL))),
        );
        let list = self.folder_rows(state.folder.as_ref(), &state.recent_folders, cx);
        self.menu.host(Kind::Folder, trigger, 300., state.centered, false, || list, state.viewport, cx)
    }

    pub fn render(&self, state: ComposerState, cx: &mut Context<Chat>) -> Div {
        let chat = cx.entity().downgrade();
        let action = if state.busy {
            icon_button("stop", IconName::Square, icons::MEDIUM)
                .tooltip(if state.stopping { "Deteniendo…" } else { "Detener" })
                .enabled(!state.stopping)
                .on_click(cx.listener(|chat, _, window, cx| chat.stop_clicked(window, cx)))
        } else {
            icon_button("send", IconName::ArrowUp, icons::LARGE)
                .primary()
                .tooltip("Enviar")
                .on_click(cx.listener(|chat, _, window, cx| chat.submit(window, cx)))
        };
        let empty = self.attachments.is_empty() && self.input.read(cx).value().trim().is_empty();
        let action = action.when(!state.busy, |button| button.enabled(!empty));
        let paste = chat.clone();
        v_flex()
            .w_full()
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .px_2()
                    .map(|area| if state.centered { area.py_2() } else { area.py(px(3.)) })
                    .gap_1()
                    .rounded_xl()
                    .bg(rgb(palette::SURFACE))
                    .border_1()
                    .border_color(rgb(palette::SELECTED))
                    // Todo el recuadro cuenta como campo de texto, no solo la línea en la que se escribe.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|chat, _, window, cx| {
                            if !window.default_prevented() {
                                chat.focus_input(window, cx);
                                window.prevent_default();
                            }
                        }),
                    )
                    // La lista de comandos se maneja sin salir del cuadro.
                    .capture_action(cx.listener(|chat, _: &MoveUp, _, cx| chat.move_command(-1, cx)))
                    .capture_action(cx.listener(|chat, _: &MoveDown, _, cx| chat.move_command(1, cx)))
                    .capture_action(cx.listener(|chat, _: &Escape, _, cx| chat.dismiss_commands(cx)))
                    .children(self.render_commands(&state.setup.info, cx))
                    .children(self.render_attachments(&state.setup.extra_folders, cx))
                    .map(|area| {
                        let add = self.render_add_menu(&state, cx);
                        let input = Textarea::new(&self.input).appearance(false).bordered(false).on_paste(
                            move |item, window, cx| {
                                paste.update(cx, |chat, cx| chat.paste(item, window, cx)).unwrap_or(false)
                            },
                        );
                        if state.centered {
                            area.child(div().min_h(px(52.)).child(input))
                                .child(h_flex().justify_between().child(add).child(action))
                        } else {
                            // Dentro de un chat va en una línea, que crece si hace falta.
                            area.child(
                                h_flex()
                                    .items_end()
                                    // Los botones, a la altura de la primera línea.
                                    .child(div().pb(px(4.5)).child(add))
                                    .child(div().flex_1().min_w_0().child(input))
                                    .child(div().pb(px(4.5)).child(action)),
                            )
                        }
                    }),
            )
            .child(
                h_flex()
                    .pt_2()
                    .px_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .child(self.render_folder_menu(&state, cx))
                            .children(state.branch.clone().map(|branch| {
                                h_flex()
                                    .px_1()
                                    .gap_1()
                                    .max_w(px(200.))
                                    .text_size(px(14.))
                                    .child(icon(IconName::GitBranch, icons::SMALL).flex_shrink_0())
                                    .child(div().min_w_0().truncate().child(branch))
                            }))
                            .child(self.render_mode_menu(&state, cx)),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .child(self.render_model_menu(&state, cx))
                            // Un chat sin empezar aún no ha usado nada.
                            .when(state.started || state.setup.context.is_some(), |row| {
                                row.child(state.setup.render_context(&chat))
                            }),
                    ),
            )
    }

    /// Devuelve si la lista estaba abierta.
    pub fn step_command(&mut self, step: isize, info: &Info, cx: &App) -> bool {
        let count = self.commands(info, cx).len();
        if count > 0 {
            self.move_selection(step, count);
        }
        count > 0
    }

    pub fn dismiss(&mut self, info: &Info, cx: &App) -> bool {
        let open = !self.commands(info, cx).is_empty();
        self.dismissed |= open;
        open
    }
}

/// Lo que el cuadro necesita saber del chat para dibujarse.
pub struct ComposerState<'a> {
    pub setup: &'a Setup,
    pub busy: bool,
    pub stopping: bool,
    pub can_compact: bool,
    /// El chat ya existe para Claude Code.
    pub started: bool,
    /// En un chat nuevo el cuadro va en el centro y los menús se abren hacia abajo.
    pub centered: bool,
    pub folder: Option<PathBuf>,
    pub recent_folders: Vec<PathBuf>,
    pub branch: Option<SharedString>,
    pub viewport: Size<Pixels>,
}
