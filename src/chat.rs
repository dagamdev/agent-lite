//! La ventana: historial, permisos pendientes y cuadro de mensaje.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, TitleBar,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputEvent, InputState, Textarea, TextareaState},
        scroll::ScrollableElement as _,
        text::TextView,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    logo::logo,
    palette,
    sidebar::{self, Sidebar},
    smooth_scroll::SmoothScroll,
    usage_meter,
};
use agent_lite_core::{
    history::{self, HistoryEntry, Index, SessionInfo},
    protocol::{self, Event, PermissionRequest},
    session::{self, Resume, Session},
    trail::{Direction, Trail},
    usage::Usage,
};

actions!(agent_lite, [FocusSearch]);

/// Tiempo mínimo que un permiso debe estar a la vista antes de poder contestarlo. Claude pide el
/// siguiente en cuanto se responde, y un doble clic aprobaría algo que no se ha llegado a leer.
const READ_DELAY: Duration = Duration::from_millis(700);

/// Entradas que se cargan de un chat anterior: Claude conserva el resto, pero mostrarlas gastaría RAM.
const HISTORY_LIMIT: usize = 400;
/// Ancho de lectura de la conversación.
const COLUMN: f32 = 760.;
/// Por debajo de este ancho la barra lateral no deja sitio para el chat.
const NARROW: f32 = 760.;
/// Al volver a la ventana se consulta otra vez el uso si tiene más de este tiempo.
const USAGE_AGE: Duration = Duration::from_secs(5 * 60);

enum Entry {
    User(SharedString),
    Assistant(String),
    Tool { id: String, summary: SharedString, state: ToolState },
    Notice { text: SharedString, is_error: bool },
}

#[derive(Clone, Copy, PartialEq)]
enum ToolState {
    Running,
    Done,
    Failed,
}

/// Sitio al que se puede volver con las flechas.
#[derive(Clone, PartialEq)]
enum Place {
    New(Option<PathBuf>),
    Saved(String),
}

impl Place {
    /// Un chat guardado puede haberse borrado desde que se vio.
    fn is_available(&self, sidebar: &Sidebar) -> bool {
        match self {
            Place::New(_) => true,
            Place::Saved(id) => sidebar.find(id).is_some(),
        }
    }
}

pub struct Chat {
    folder: Option<PathBuf>,
    model_override: Option<String>,
    model: SharedString,
    pub sidebar: Sidebar,
    sidebar_open: bool,
    search: Entity<InputState>,
    usage: Option<Usage>,
    /// Consulta del uso con un proceso aparte, cuando no hay sesión.
    usage_task: Option<Task<()>>,
    /// Última vez que se pidió el uso.
    usage_asked: Instant,
    scroll: SmoothScroll,
    index: Arc<Mutex<Index>>,
    /// Chat que se ve, si ya está guardado.
    current: Option<String>,
    /// Chats vistos, para las flechas de la barra de título.
    trail: Trail<Place>,
    /// Lectura en curso; al reemplazarla se cancela la anterior.
    loading: Option<Task<()>>,
    session: Option<Session>,
    events: Option<Task<()>>,
    entries: Vec<Entry>,
    list: ListState,
    input: Entity<TextareaState>,
    /// Puede haber varios a la vez si Claude lanza herramientas en paralelo.
    permissions: VecDeque<PermissionRequest>,
    /// Momento en que apareció el permiso que se está mostrando.
    shown_since: Instant,
    busy: bool,
    stopping: bool,
    _subscriptions: [Subscription; 3],
}

impl Chat {
    pub fn new(
        folder: Option<PathBuf>,
        model_override: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Escribe un mensaje. Intro envía, Mayús+Intro salta de línea.")
        });
        let input_events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));

        let search = cx.new(|cx| {
            InputState::new(window, cx).clean_on_escape().placeholder(if cfg!(target_os = "macos") {
                "Buscar chats (⌘K)"
            } else {
                "Buscar chats (Ctrl+K)"
            })
        });
        let search_events =
            cx.subscribe_in(&search, window, |this, search, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.sidebar.set_query(&search.read(cx).value());
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(first) = this.sidebar.results().first().map(|session| (*session).clone()) {
                        this.open(first, window, cx);
                    }
                }
                _ => {}
            });
        // El uso también crece desde otros programas.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && this.usage_asked.elapsed() >= USAGE_AGE {
                this.refresh_usage(cx);
            }
        });

        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let mut chat = Self {
            trail: Trail::new(Place::New(folder.clone())),
            folder,
            model_override,
            model: "".into(),
            sidebar: Sidebar::default(),
            sidebar_open: true,
            search,
            usage: None,
            usage_task: None,
            usage_asked: Instant::now(),
            scroll: SmoothScroll::default(),
            index: Arc::default(),
            current: None,
            loading: None,
            session: None,
            events: None,
            entries: Vec::new(),
            list,
            input,
            permissions: VecDeque::new(),
            shown_since: Instant::now(),
            busy: false,
            stopping: false,
            _subscriptions: [input_events, search_events, activation],
        };
        chat.refresh_sessions(cx);
        chat.refresh_usage(cx);
        // Al salir sí se espera, para que el chat quede bien cerrado.
        cx.on_app_quit(|chat, _| {
            chat.session = None;
            async {}
        })
        .detach();
        chat
    }

    /// Vuelve a leer la lista de chats sin detener la interfaz.
    fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        let index = self.index.clone();
        let scan = cx
            .background_spawn(async move { index.lock().map(|mut index| index.scan()).unwrap_or_default() });
        cx.spawn(async move |this, cx| {
            let sessions = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar.set_sessions(sessions);
                cx.notify();
            });
        })
        .detach();
    }

    /// Consulta el uso del plan. Con un chat en marcha se lo pregunta a su proceso, para no abrir otro.
    pub fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_asked = Instant::now();
        if let Some(session) = &mut self.session {
            session.request_usage();
        } else if self.usage_task.is_none() {
            let fetch = cx.background_spawn(async { session::fetch_usage() });
            self.usage_task = Some(cx.spawn(async move |this, cx| {
                let usage = fetch.await;
                let _ = this.update(cx, |this, cx| {
                    this.usage_task = None;
                    this.set_usage(usage, cx);
                });
            }));
            cx.notify();
        }
    }

    /// Si una consulta falla se conserva el último dato conocido.
    fn set_usage(&mut self, usage: Option<Usage>, cx: &mut Context<Self>) {
        if usage.is_some() {
            self.usage = usage;
        }
        cx.notify();
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        if window.viewport_size().width >= px(NARROW) {
            self.search.update(cx, |search, cx| search.focus(window, cx));
        }
        cx.notify();
    }

    /// Cambiar de chat cierra el proceso actual, así que no se permite a mitad de una respuesta.
    fn can_leave(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy {
            self.notice("Claude está trabajando. Pulsa «Detener» antes de cambiar de chat.", false);
            self.list.scroll_to_end();
            cx.notify();
        }
        !self.busy
    }

    pub fn new_chat(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_leave(cx) {
            self.reset(cx);
            self.folder = folder.or(self.folder.take());
            self.trail_new();
            self.focus_input(window, cx);
        }
    }

    /// Apunta que se está en un chat nuevo. Si ya se estaba en otro sin empezar, lo sustituye.
    fn trail_new(&mut self) {
        let place = Place::New(self.folder.clone());
        match self.trail.current() {
            Place::New(_) => self.trail.replace(place),
            Place::Saved(_) => self.trail.visit(place),
        }
    }

    /// Va al chat visto antes o después del actual.
    fn navigate(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let reachable = self.trail.peek(direction, |place| place.is_available(&self.sidebar)).is_some();
        if !reachable || !self.can_leave(cx) {
            return;
        }
        match self.trail.go(direction, |place| place.is_available(&self.sidebar)).cloned() {
            Some(Place::New(folder)) => {
                self.reset(cx);
                self.folder = folder;
                self.focus_input(window, cx);
            }
            Some(Place::Saved(id)) => {
                if let Some(info) = self.sidebar.find(&id).cloned() {
                    self.show_chat(info, window, cx);
                }
            }
            None => {}
        }
    }

    pub fn open(&mut self, info: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.current.as_ref() == Some(&info.id) || !self.can_leave(cx) {
            return;
        }
        self.trail.visit(Place::Saved(info.id.clone()));
        self.show_chat(info, window, cx);
    }

    fn show_chat(&mut self, info: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        self.reset(cx);
        self.folder = Some(info.folder);
        self.current = Some(info.id);
        self.focus_input(window, cx);
        let load = cx.background_spawn(async move { history::load(&info.path, HISTORY_LIMIT) });
        self.loading = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                match loaded {
                    Ok((entries, truncated)) => this.show_history(entries, truncated),
                    Err(error) => this.notice(format!("No pude leer este chat: {error}"), true),
                }
                cx.notify();
            });
        }));
    }

    fn show_history(&mut self, entries: Vec<HistoryEntry>, truncated: bool) {
        if truncated {
            self.notice(
                format!("Se muestran las últimas {HISTORY_LIMIT} entradas. Claude recuerda también las anteriores."),
                false,
            );
        }
        for entry in entries {
            self.push(match entry {
                HistoryEntry::User(text) => Entry::User(text.into()),
                HistoryEntry::Assistant(text) => Entry::Assistant(text),
                HistoryEntry::Tool { id, summary, failed } => Entry::Tool {
                    id,
                    summary: summary.into(),
                    state: if failed { ToolState::Failed } else { ToolState::Done },
                },
            });
        }
        self.list.scroll_to_end();
    }

    fn push(&mut self, entry: Entry) {
        let end = self.entries.len();
        self.entries.push(entry);
        self.list.splice(end..end, 1);
    }

    fn notice(&mut self, text: impl Into<SharedString>, is_error: bool) {
        self.push(Entry::Notice { text: text.into(), is_error });
    }

    fn close_session(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            // El cierre espera a Claude Code: fuera del hilo de la interfaz para no congelarla.
            cx.background_spawn(async move { drop(session) }).detach();
        }
    }

    /// Cierra el proceso y vacía la conversación.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.events = None;
        self.close_session(cx);
        self.loading = None;
        self.current = None;
        self.model = "".into();
        self.entries.clear();
        self.list.reset(0);
        self.permissions.clear();
        self.busy = false;
        self.stopping = false;
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_leave(cx) {
            return;
        }
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Usar esta carpeta".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = choice.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.folder.as_ref() != Some(&folder) {
                    this.reset(cx);
                    this.folder = Some(folder);
                    this.trail_new();
                }
                this.focus_input(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.busy || self.loading.is_some() {
            return;
        }
        let Some(folder) = self.folder.clone() else {
            self.choose_folder(window, cx);
            return;
        };
        // El proceso se abre con el primer mensaje para no gastar memoria antes.
        if self.session.is_none() {
            if !folder.is_dir() {
                self.notice(format!("La carpeta de este chat ya no existe: {}", folder.display()), true);
                self.list.scroll_to_end();
                cx.notify();
                return;
            }
            let resume = self.current.clone().map(|id| {
                // Dos procesos escribiendo en el mismo registro lo estropearían.
                let fork = history::open_elsewhere().contains(&id);
                Resume { id, fork }
            });
            if resume.as_ref().is_some_and(|resume| resume.fork) {
                self.notice("Este chat está abierto en otro programa: sigues en una copia.", false);
            }
            match Session::start(&folder, self.model_override.as_deref(), resume.as_ref()) {
                Ok((session, incoming)) => {
                    self.session = Some(session);
                    self.events = Some(cx.spawn(async move |this, cx| {
                        while let Ok(event) = incoming.recv().await {
                            if this.update(cx, |this, cx| this.handle(event, cx)).is_err() {
                                break;
                            }
                        }
                    }));
                }
                Err(error) => {
                    self.notice(error, true);
                    cx.notify();
                    return;
                }
            }
        }
        if let Some(session) = &self.session {
            session.send(protocol::user_message(&text));
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_input(window, cx);
        self.push(Entry::User(text.into()));
        self.list.scroll_to_end();
        self.busy = true;
        self.stopping = false;
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        // Interrumpir no contesta los permisos en espera: se rechazan antes.
        while !self.permissions.is_empty() {
            self.answer(false, cx);
        }
        if let Some(session) = &mut self.session {
            session.interrupt();
            self.stopping = true;
        }
        cx.notify();
    }

    /// Respuesta desde los botones.
    fn decide(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_since.elapsed() >= READ_DELAY {
            self.answer(allow, cx);
        }
        self.focus_input(window, cx);
    }

    /// Los botones se quedan con el foco al pulsarlos; se devuelve para poder seguir escribiendo.
    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn answer(&mut self, allow: bool, cx: &mut Context<Self>) {
        if let Some(request) = self.permissions.pop_front() {
            if let Some(session) = &self.session {
                session.send(protocol::permission_response(&request, allow));
            }
            self.shown_since = Instant::now();
            cx.notify();
        }
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Ready { model, session_id } => {
                self.model = model.into();
                // Un chat nuevo o una copia estrenan identificador: siguen siendo el mismo sitio.
                self.trail.replace(Place::Saved(session_id.clone()));
                self.current = Some(session_id);
            }
            Event::TextDelta(delta) => {
                if let Some(Entry::Assistant(text)) = self.entries.last_mut() {
                    text.push_str(&delta);
                    let last = self.entries.len() - 1;
                    self.list.remeasure_items(last..last + 1);
                } else {
                    self.push(Entry::Assistant(delta));
                }
            }
            Event::ToolUse { id, name, input } => self.push(Entry::Tool {
                id,
                summary: protocol::tool_summary(&name, &input).into(),
                state: ToolState::Running,
            }),
            Event::ToolResult { id: done, is_error, text } => {
                for entry in &mut self.entries {
                    if let Entry::Tool { id, state, .. } = entry
                        && *id == done
                    {
                        *state = if is_error { ToolState::Failed } else { ToolState::Done };
                    }
                }
                if is_error && !self.stopping {
                    let first = text.lines().next().unwrap_or_default().to_string();
                    self.notice(first, true);
                }
            }
            Event::Permission(request) => {
                if self.permissions.is_empty() {
                    self.shown_since = Instant::now();
                }
                self.permissions.push_back(request);
            }
            Event::PermissionCancelled { request_id } => {
                self.permissions.retain(|request| request.request_id != request_id);
                self.shown_since = Instant::now();
            }
            Event::UnsupportedRequest { request_id, subtype } => {
                if let Some(session) = &self.session {
                    session.send(protocol::unsupported_response(&request_id, &subtype));
                }
            }
            Event::Usage(usage) => self.set_usage(usage, cx),
            Event::TurnEnded { error } => {
                self.permissions.clear();
                if self.stopping {
                    self.notice("Detenido.", false);
                } else if let Some(error) = error {
                    self.notice(error, true);
                }
                self.busy = false;
                self.refresh_sessions(cx);
                self.refresh_usage(cx);
                self.stopping = false;
            }
            Event::Exited { detail } => {
                self.close_session(cx);
                self.permissions.clear();
                self.busy = false;
                self.stopping = false;
                let text = if detail.is_empty() {
                    "Claude Code se ha cerrado. El próximo mensaje lo volverá a abrir.".to_string()
                } else {
                    format!("Claude Code se ha cerrado: {detail}")
                };
                self.notice(text, true);
            }
        }
        cx.notify();
    }

    fn render_entry(&self, index: usize, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let content = match &self.entries[index] {
            Entry::User(text) => h_flex()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.85))
                        .px_4()
                        .py_2()
                        .rounded_xl()
                        .bg(rgb(palette::SURFACE))
                        .child(text.clone()),
                )
                .into_any_element(),
            Entry::Assistant(text) => TextView::markdown(("message", index), text.clone())
                .selectable(true)
                // Una imagen remota podría enviar datos fuera al cargarse: solo se admiten las incrustadas.
                .image_source(|uri| {
                    if uri.starts_with("data:") {
                        uri.clone().into()
                    } else {
                        SharedUri::from("https://blocked.invalid/").into()
                    }
                })
                .into_any_element(),
            Entry::Tool { summary, state, .. } => {
                let (mark, color) = match state {
                    ToolState::Running => ("…", theme.muted_foreground),
                    ToolState::Done => ("✓", theme.muted_foreground),
                    ToolState::Failed => ("✕", theme.danger),
                };
                h_flex()
                    .gap_2()
                    .text_size(px(13.))
                    .text_color(theme.muted_foreground)
                    .child(div().text_color(color).child(mark))
                    .child(div().min_w_0().truncate().child(summary.clone()))
                    .into_any_element()
            }
            Entry::Notice { text, is_error } => div()
                .text_size(px(13.))
                .text_color(if *is_error { theme.danger } else { theme.muted_foreground })
                .child(text.clone())
                .into_any_element(),
        };
        // Las filas de la lista no aplican los márgenes automáticos: hay que centrarlas desde fuera.
        h_flex().w_full().justify_center().child(column().py(px(6.)).child(content)).into_any_element()
    }

    fn render_permission(
        &self,
        request: &PermissionRequest,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let waiting = self.permissions.len() - 1;
        let card = v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .rounded_xl()
            .bg(rgb(palette::SIDEBAR))
            .border_1()
            .border_color(rgb(palette::ACCENT))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child(format!("Claude quiere usar {}", request.tool)),
                    )
                    .when(waiting > 0, |row| {
                        row.child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(palette::MUTED))
                                .child(format!("{waiting} más en espera")),
                        )
                    }),
            )
            .child(
                // Texto sin formato y completo, con desplazamiento si no cabe.
                div()
                    .id(SharedString::from(format!("detail-{}", request.request_id)))
                    .max_h(px(260.))
                    .p_2()
                    .rounded_md()
                    .bg(rgb(palette::BACKGROUND))
                    .font_family("Consolas")
                    .text_size(px(13.))
                    .overflow_y_scroll()
                    .child(SharedString::from(protocol::permission_detail(&request.input))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("deny")
                            .outline()
                            .label("Rechazar")
                            .on_click(cx.listener(|this, _, window, cx| this.decide(false, window, cx))),
                    )
                    .child(
                        Button::new("allow")
                            .primary()
                            .label("Permitir una vez")
                            .on_click(cx.listener(|this, _, window, cx| this.decide(true, window, cx))),
                    ),
            );
        column().pb_2().child(card)
    }

    /// Barra de título de la ventana: navegación sobre la columna de chats y título del chat.
    fn render_title_bar(&self, sidebar_visible: bool, narrow: bool, cx: &mut Context<Self>) -> TitleBar {
        let title = self
            .current
            .as_deref()
            .and_then(|id| self.sidebar.find(id))
            .map_or_else(|| "Chat nuevo".into(), |session| SharedString::from(session.title.clone()));
        let arrow = |id: &'static str, icon, tooltip: &'static str, direction| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .tooltip(tooltip)
                .disabled(self.trail.peek(direction, |place| place.is_available(&self.sidebar)).is_none())
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(direction, window, cx)))
        };
        // Sin `occlude`, Windows trataría los botones como zona para arrastrar la ventana.
        let buttons = h_flex()
            .occlude()
            .gap_1()
            .child(
                Button::new("sidebar")
                    .ghost()
                    .small()
                    .icon(IconName::PanelLeft)
                    .tooltip(if sidebar_visible { "Ocultar los chats" } else { "Mostrar los chats" })
                    .disabled(narrow)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_open = !this.sidebar_open;
                        cx.notify();
                    })),
            )
            .child(arrow("back", IconName::ArrowLeft, "Chat anterior", Direction::Back))
            .child(arrow("forward", IconName::ArrowRight, "Chat siguiente", Direction::Forward));
        TitleBar::new()
            .h(px(44.))
            .pl_0()
            .bg(rgb(palette::BACKGROUND))
            .border_color(rgb(palette::BORDER))
            .child(
                h_flex()
                    .size_full()
                    .min_w_0()
                    .child(
                        h_flex()
                            .h_full()
                            .flex_shrink_0()
                            .px_4()
                            .gap_3()
                            .when(sidebar_visible, |area| {
                                area.w(px(sidebar::WIDTH))
                                    .bg(rgb(palette::SIDEBAR))
                                    .border_r_1()
                                    .border_color(rgb(palette::BORDER))
                            })
                            .child(logo(px(20.)))
                            .child(buttons),
                    )
                    .child(div().min_w_0().px_4().truncate().text_size(px(14.)).child(title)),
            )
    }

    /// Cuadro de mensaje, con la carpeta y el modelo debajo.
    fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let folder = match &self.folder {
            Some(folder) => sidebar::folder_name(folder),
            None => "Elegir carpeta…".into(),
        };
        let action = if self.busy {
            Button::new("stop")
                .icon(IconName::Close)
                .tooltip(if self.stopping { "Deteniendo…" } else { "Detener" })
                .disabled(self.stopping)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.stop(cx);
                    this.focus_input(window, cx);
                }))
        } else {
            Button::new("send")
                .primary()
                .icon(IconName::ArrowUp)
                .tooltip("Enviar")
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        };
        column()
            .pb_3()
            .child(
                v_flex()
                    .w_full()
                    .p_2()
                    .gap_1()
                    .rounded_xl()
                    .bg(rgb(palette::SURFACE))
                    .border_1()
                    .border_color(rgb(palette::SELECTED))
                    .child(Textarea::new(&self.input).appearance(false).bordered(false))
                    .child(h_flex().justify_end().child(action)),
            )
            .child(
                h_flex()
                    .pt_2()
                    .justify_between()
                    .child(
                        Button::new("folder")
                            .ghost()
                            .small()
                            .icon(IconName::Folder)
                            .label(folder)
                            .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx))),
                    )
                    .child(
                        div()
                            .px_2()
                            .text_size(px(13.))
                            .text_color(rgb(palette::MUTED))
                            .child(self.model.clone()),
                    ),
            )
    }
}

/// Columna centrada en la que va toda la conversación.
fn column() -> Div {
    v_flex().w_full().max_w(px(COLUMN)).mx_auto().px_4()
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < px(NARROW);
        let sidebar_visible = self.sidebar_open && !narrow;
        let sidebar = sidebar_visible.then(|| {
            let usage = usage_meter::render(self.usage.as_ref(), self.usage_task.is_some(), cx);
            self.sidebar.render(self.current.as_deref(), &self.search, usage, cx).into_any_element()
        });
        let title_bar = self.render_title_bar(sidebar_visible, narrow, cx);
        let permission = self
            .permissions
            .front()
            .cloned()
            .map(|request| self.render_permission(&request, cx).into_any_element());
        let composer = self.render_composer(cx).into_any_element();
        let empty = self.entries.is_empty();
        let chat = cx.entity();

        let content = h_flex().w_full().flex_1().min_h_0().items_start().children(sidebar).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .when(empty, |area| {
                            area.child(
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .gap_4()
                                    .text_color(rgb(palette::MUTED))
                                    .child(logo(px(64.)))
                                    .child(match (&self.loading, &self.folder) {
                                        (Some(_), _) => "Abriendo el chat…",
                                        (None, Some(_)) => "¿Qué hacemos hoy?",
                                        (None, None) => "Elige una carpeta para empezar",
                                    }),
                            )
                        })
                        .when(!empty, |area| {
                            area.child(
                                list(self.list.clone(), move |index, _, cx| {
                                    chat.read(cx).render_entry(index, cx)
                                })
                                .size_full()
                                .py_4(),
                            )
                            .vertical_scrollbar(&self.list)
                        }),
                )
                .children(permission)
                .child(composer),
        );

        let go = |direction| {
            cx.listener(move |this, _: &MouseDownEvent, window, cx| this.navigate(direction, window, cx))
        };
        v_flex()
            .size_full()
            .bg(rgb(palette::BACKGROUND))
            .text_color(rgb(palette::TEXT))
            .text_size(px(15.))
            .on_action(cx.listener(Self::focus_search))
            // Botones laterales del ratón.
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), go(Direction::Back))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), go(Direction::Forward))
            .child(self.scroll.layer())
            .child(title_bar)
            .child(content)
    }
}
