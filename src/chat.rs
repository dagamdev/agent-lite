//! La ventana: estado del chat, eventos de Claude Code y disposición de las columnas.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gpui_kit::{
    component::{
        Selectable as _, Sizable as _, TitleBar, WindowExt as _,
        button::{ButtonVariant, ButtonVariants as _},
        h_flex,
        input::{InputEvent, InputState, TextareaState},
        menu::DropdownMenu as _,
        notification::Notification,
        scroll::ScrollableElement as _,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    composer::{Attachment, Composer, ComposerState},
    details::{self, Details},
    icons::{self, ButtonExt as _, IconName, button, icon_button},
    menu::{self, Menu},
    palette,
    panel::{self, Panel, Target},
    request::{self, Answers},
    sidebar::{self, Sidebar},
    smooth_scroll::SmoothScroll,
    transcript::{self, Activity, Entry},
    usage_meter,
};
use agent_lite_core::{
    activity::{self, FileChange},
    app_tools, git,
    history::{self, HistoryEntry, Index, SessionInfo},
    info::Applied,
    protocol::{self, Event, PermissionRequest, Query},
    session::{self, Options, Resume, SavedChat, Session},
    settings::{Settings, new_scratch_folder},
    time::Timestamp,
    trail::{Direction, Trail},
    usage::Usage,
};

actions!(agent_lite, [NewChat, FocusSearch, OpenChanges, OpenFiles, AttachFiles]);

/// Tiempo mínimo que un permiso debe estar a la vista antes de poder contestarlo. Claude pide el
/// siguiente en cuanto se responde, y un doble clic aprobaría algo que no se ha llegado a leer.
const READ_DELAY: Duration = Duration::from_millis(700);

/// Entradas que se cargan de un chat anterior: Claude conserva el resto, pero mostrarlas gastaría RAM.
const HISTORY_LIMIT: usize = 400;
/// Ancho del cuadro de mensaje; el texto va un poco más adentro.
const COLUMN: f32 = 768.;
const TEXT_INSET: f32 = 20.;
/// En un chat nuevo el cuadro es más estrecho.
const HOME_COLUMN: f32 = 656.;
/// Lo que ocupan los botones de minimizar, maximizar y cerrar.
const WINDOW_CONTROLS: f32 = if cfg!(target_os = "macos") { 0. } else { 102. };
/// Por debajo de este ancho la barra lateral no deja sitio para el chat.
const NARROW: f32 = 760.;
/// Ancho mínimo del chat para que quepa otra columna a su lado.
const MIN_CHAT: f32 = 420.;
/// Al volver a la ventana se consulta otra vez el uso si tiene más de este tiempo.
const USAGE_AGE: Duration = Duration::from_secs(5 * 60);
const RECENT_FOLDERS: usize = 12;
/// Mientras Claude trabaja, el contexto se consulta como mucho cada este tiempo.
const CONTEXT_AGE: Duration = Duration::from_secs(8);
/// Espera antes de calcular el contexto de un chat guardado, por si solo se está pasando por él.
const CONTEXT_DELAY: Duration = Duration::from_millis(400);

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

/// Datos de la carpeta que se leen del disco, fuera del hilo de la interfaz.
#[derive(Default)]
struct FolderFacts {
    branch: Option<SharedString>,
    instructions: Option<PathBuf>,
    memory: Option<PathBuf>,
    /// Líneas añadidas y quitadas sin confirmar.
    uncommitted: (usize, usize),
}

pub struct Chat {
    folder: Option<PathBuf>,
    facts: FolderFacts,
    settings: Settings,
    pub sidebar: Sidebar,
    sidebar_open: bool,
    details_open: bool,
    pub panel: Panel,
    search: Entity<InputState>,
    usage: Option<Usage>,
    user_name: Option<SharedString>,
    /// Cálculo del contexto de un chat guardado.
    context_task: Option<Task<()>>,
    context_asked: Instant,
    /// Consulta con un proceso aparte, cuando no hay sesión.
    query_task: Option<Task<()>>,
    /// Última vez que se pidió el uso.
    usage_asked: Instant,
    scroll: SmoothScroll,
    /// Recibe el foco al pulsar fuera de un campo de texto.
    content_focus: FocusHandle,
    index: Arc<Mutex<Index>>,
    /// Chat que se ve, si ya está guardado.
    current: Option<String>,
    /// Chats vistos, para las flechas de la barra de título.
    trail: Trail<Place>,
    /// Lectura en curso; al reemplazarla se cancela la anterior.
    loading: Option<Task<()>>,
    session: Option<Session>,
    /// El proceso se está cerrando para volver a abrirse con otras opciones.
    restarting: Option<Task<()>>,
    events: Option<Task<()>>,
    entries: Vec<Entry>,
    /// Entrada en la que empezó la respuesta actual.
    turn_start: usize,
    list: ListState,
    pub composer: Composer,
    /// Puede haber varios a la vez si Claude lanza herramientas en paralelo.
    permissions: VecDeque<PermissionRequest>,
    answers: Answers,
    /// Carpeta a la que se ha aceptado mover el chat cuando acabe la respuesta.
    moving_to: Option<PathBuf>,
    /// Momento en que apareció el permiso que se está mostrando.
    shown_since: Instant,
    busy: bool,
    stopping: bool,
    _subscriptions: [Subscription; 4],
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
                .placeholder("Describe una tarea o escribe / para comandos")
        });
        let input_events =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                InputEvent::Change => {
                    this.composer.text_changed();
                    cx.notify();
                }
                _ => {}
            });
        input.update(cx, |input, cx| input.focus(window, cx));

        let search = cx.new(|cx| InputState::new(window, cx).clean_on_escape().placeholder("Buscar"));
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
            if !window.is_window_active() {
                return;
            }
            if this.usage_asked.elapsed() >= USAGE_AGE {
                this.refresh_usage(cx);
            }
            // Quizá se vuelve de poner la carpeta en su sitio.
            if this.orphan().is_some() {
                this.refresh_sessions(cx);
            }
        });

        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let settings = Settings::load();
        let folder_search = cx.new(|cx| InputState::new(window, cx).placeholder("Busca carpetas"));
        let folder_events =
            cx.subscribe_in(&folder_search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.composer.menu.search_changed();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let recent = this.sidebar.recent_folders(RECENT_FOLDERS);
                    let rows = this.composer.folder_rows(this.folder.as_ref(), &recent, cx);
                    if let Some(action) = this.composer.menu.confirm(&rows) {
                        this.run_menu_action(&action, window, cx);
                    }
                    cx.notify();
                }
                _ => {}
            });
        let mut composer = Composer::new(input, Menu::new(folder_search, cx));
        composer.model = model_override.or_else(|| settings.model.clone());
        composer.effort = settings.effort.clone();
        let mut chat = Self {
            trail: Trail::new(Place::New(folder.clone())),
            folder,
            facts: FolderFacts::default(),
            settings,
            sidebar: Sidebar::default(),
            sidebar_open: true,
            details_open: false,
            panel: Panel::default(),
            search,
            usage: None,
            user_name: None,
            context_task: None,
            context_asked: Instant::now(),
            query_task: None,
            usage_asked: Instant::now(),
            scroll: SmoothScroll::default(),
            content_focus: cx.focus_handle(),
            index: Arc::default(),
            current: None,
            loading: None,
            session: None,
            restarting: None,
            events: None,
            entries: Vec::new(),
            turn_start: 0,
            list,
            composer,
            permissions: VecDeque::new(),
            answers: Answers::new(),
            moving_to: None,
            shown_since: Instant::now(),
            busy: false,
            stopping: false,
            _subscriptions: [input_events, search_events, folder_events, activation],
        };
        chat.refresh_sessions(cx);
        chat.refresh_facts(cx);
        chat.query_without_session(&[Query::Info, Query::Applied, Query::Usage], cx);
        chat.load_user_name(cx);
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
                let was_orphan = this.orphan().is_some();
                this.sidebar.set_sessions(sessions, &this.settings);
                if was_orphan && this.orphan().is_none() && this.current.is_some() {
                    this.refresh_facts(cx);
                    this.load_saved_context(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// El chat que se ve, si su carpeta ya no existe y por eso solo se puede leer.
    fn orphan(&self) -> Option<&SessionInfo> {
        self.sidebar.find(self.current.as_deref()?).filter(|session| session.orphan)
    }

    /// Rama, instrucciones y memoria de la carpeta actual.
    fn refresh_facts(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.facts = FolderFacts::default();
            return;
        };
        let read = cx.background_spawn({
            let folder = folder.clone();
            async move {
                let (instructions, memory) = history::instructions_and_memory(&folder);
                let uncommitted =
                    git::working_tree_diff(&folder).map(|diff| git::count_lines(&diff)).unwrap_or_default();
                FolderFacts {
                    branch: git::branch(&folder).map(Into::into),
                    instructions,
                    memory,
                    uncommitted,
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let facts = read.await;
            let _ = this.update(cx, |this, cx| {
                // Mientras se leía se pudo cambiar de carpeta.
                if this.folder.as_ref() == Some(&folder) {
                    this.facts = facts;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn query_without_session(&mut self, queries: &[Query], cx: &mut Context<Self>) {
        if self.query_task.is_some() {
            return;
        }
        let queries = queries.to_vec();
        let fetch = cx.background_spawn(async move { session::fetch(&queries, None) });
        self.query_task = Some(cx.spawn(async move |this, cx| {
            let events = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.query_task = None;
                for event in events {
                    match event {
                        Event::Applied(applied) => {
                            this.composer.default_effort = applied.effort.clone();
                            this.handle(Event::Applied(applied), cx);
                        }
                        event => this.handle(event, cx),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Consulta el uso del plan. Con un chat en marcha se lo pregunta a su proceso, para no abrir otro.
    pub fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_asked = Instant::now();
        match &mut self.session {
            Some(session) => session.ask(&Query::Usage),
            // Si la primera consulta falló, aún faltan los modelos.
            None if self.composer.info.models.is_empty() => {
                self.query_without_session(&[Query::Info, Query::Applied, Query::Usage], cx);
            }
            None => self.query_without_session(&[Query::Usage], cx),
        }
    }

    fn load_user_name(&mut self, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async { git::user_name() });
        cx.spawn(async move |this, cx| {
            let name = read.await;
            let _ = this.update(cx, |this, cx| {
                this.user_name = name.map(Into::into);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_context(&mut self, cx: &mut Context<Self>) {
        self.context_asked = Instant::now();
        if let Some(session) = &mut self.session {
            session.ask(&Query::Context);
        } else if self.composer.context.is_none() && self.context_task.is_none() {
            self.load_saved_context(cx);
        }
    }

    /// Calcula el contexto de un chat guardado sin reanudarlo de verdad.
    fn load_saved_context(&mut self, cx: &mut Context<Self>) {
        let (Some(folder), Some(id)) = (self.folder.clone(), self.current.clone()) else { return };
        if !folder.is_dir() {
            return;
        }
        self.composer.context_loading = true;
        let chat = SavedChat { folder, id };
        self.context_task = Some(cx.spawn(async move |this, cx| {
            // Al cambiar de chat se suelta esta tarea y no llega a abrirse ningún proceso.
            cx.background_executor().timer(CONTEXT_DELAY).await;
            let fetch =
                cx.background_executor().spawn(async move { session::fetch(&[Query::Context], Some(&chat)) });
            let events = fetch.await;
            let _ = this.update(cx, |this, cx| {
                this.context_task = None;
                this.composer.context_loading = false;
                // Si ya se envió un mensaje, el dato de la sesión es más reciente.
                if this.session.is_none() {
                    events.into_iter().for_each(|event| this.handle(event, cx));
                }
                cx.notify();
            });
        }));
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        if window.viewport_size().width >= px(NARROW) {
            self.search.update(cx, |search, cx| search.focus(window, cx));
        }
        cx.notify();
    }

    pub fn change_settings(&mut self, change: &dyn Fn(&mut Settings), cx: &mut Context<Self>) {
        change(&mut self.settings);
        self.settings.save();
        self.sidebar.rebuild(&self.settings);
        cx.notify();
    }

    pub fn toggle_pinned(&mut self, id: &str, cx: &mut Context<Self>) {
        self.change_settings(
            &|settings| match settings.pinned.iter().position(|pinned| pinned == id) {
                Some(index) => {
                    settings.pinned.remove(index);
                }
                None => settings.pinned.push(id.to_string()),
            },
            cx,
        );
    }

    /// Pregunta antes de borrar un chat, porque no se puede recuperar.
    pub fn confirm_delete(&mut self, session: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        let chat = cx.entity().downgrade();
        let untouched = if session.orphan { "" } else { "Los archivos de su carpeta no se tocan. " };
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (chat, session) = (chat.clone(), session.clone());
            dialog
                .confirm()
                .title("¿Eliminar este chat?")
                .description(format!(
                    "«{}» se borrará de este equipo y tampoco se podrá abrir desde otros programas de Claude. \
                     {untouched}No se puede deshacer.",
                    session.title
                ))
                .ok_text("Eliminar")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancelar")
                .on_ok(move |_, window, cx| {
                    let _ = chat.update(cx, |chat, cx| chat.delete(session.clone(), window, cx));
                    true
                })
        });
    }

    fn delete(&mut self, info: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        let mut closing = None;
        if self.current.as_ref() == Some(&info.id) {
            if !self.can_leave(cx) {
                return;
            }
            closing = self.session.take();
            self.new_chat(None, window, cx);
        }
        let id = info.id.clone();
        let remove = cx.background_spawn(async move {
            // Hasta que su proceso no termina, el chat consta como abierto.
            drop(closing);
            history::delete(&info).map_err(|error| format!("No pude eliminar «{}»: {error}", info.title))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = remove.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    if this.settings.pinned.contains(&id) {
                        this.toggle_pinned(&id, cx);
                    }
                    this.refresh_sessions(cx);
                }
                Err(error) => window.push_notification(Notification::error(error), cx),
            });
        })
        .detach();
    }

    /// Elige a mano la carpeta en la que debe continuar un chat.
    pub fn pick_new_folder(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(true, "Mover aquí", window, cx, move |this, mut paths, window, cx| {
            let is_current = this.current.as_ref() == Some(&id);
            // Con el selector abierto pudo empezar otra respuesta.
            if !is_current || this.can_leave(cx) {
                this.move_chat(id, paths.remove(0), window, cx);
            }
        });
    }

    /// Mueve el chat si se aceptó y la respuesta ya ha acabado.
    fn finish_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let (Some(folder), Some(id)) = (self.moving_to.take(), self.current.clone()) {
            self.move_chat(id, folder, window, cx);
            // Al cerrar el proceso se pierde la consulta que se le acababa de hacer.
            self.refresh_usage(cx);
        }
    }

    /// Hace que un chat guardado continúe en otra carpeta. Si es el que se ve, no debe haber una respuesta en curso.
    fn move_chat(&mut self, id: String, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let mut closing = None;
        if self.current.as_ref() == Some(&id) {
            if self.restarting.is_some() {
                return;
            }
            closing = self.session.take();
            self.events = None;
        }
        let index = self.index.clone();
        let relocate = cx.background_spawn({
            let (id, folder) = (id.clone(), folder.clone());
            async move {
                // Hasta que su proceso no termina, el chat consta como abierto y se sigue escribiendo en él.
                drop(closing);
                let mut index = index.lock().map_err(|_| "no pude leer los chats.".to_string())?;
                // Se busca ahora: un chat recién empezado aún no estaba en la lista.
                let session = index.scan().into_iter().find(|session| session.id == id);
                history::relocate(&session.ok_or("no encuentro su registro.")?, &folder)?;
                Ok::<_, String>(index.scan())
            }
        });
        let is_current = self.current.as_ref() == Some(&id);
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = relocate.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if is_current {
                    this.restarting = None;
                }
                match result {
                    Ok(sessions) => {
                        this.sidebar.set_sessions(sessions, &this.settings);
                        // Mientras tanto se pudo abrir otro chat.
                        if this.current.as_ref() == Some(&id) {
                            this.enter_folder(folder, window, cx);
                        }
                    }
                    Err(error) => {
                        let error = format!("No pude mover el chat: {error}");
                        window.push_notification(Notification::error(error), cx);
                    }
                }
                cx.notify();
            });
        });
        if is_current {
            // Impide enviar mensajes hasta que el chat esté en su sitio.
            self.restarting = Some(task);
        } else {
            task.detach();
        }
        cx.notify();
    }

    /// El chat que se ve ya está en otra carpeta: pone al día lo que depende de ella.
    fn enter_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.notice(format!("El chat continúa en {}", folder.display()), false);
        self.list.scroll_to_end();
        self.panel.change_folder(&folder);
        self.set_folder(Some(folder), cx);
        if self.panel.shows_changes() {
            self.reload_changes(cx);
        }
        self.load_saved_context(cx);
        self.focus_input(window, cx);
    }

    /// Cambiar de chat cierra el proceso actual, así que no se permite a mitad de una respuesta.
    fn can_leave(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy {
            self.notice("Claude está trabajando. Pulsa «Detener» antes de continuar.", false);
            self.list.scroll_to_end();
            cx.notify();
        }
        !self.busy
    }

    pub fn new_chat(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_leave(cx) {
            self.reset(cx);
            // La carpeta de un chat sin proyecto es solo suya: el siguiente estrena otra.
            let reusable = |folder: &PathBuf| !sidebar::is_scratch(folder) && folder.is_dir();
            let folder = folder.or(self.folder.take().filter(reusable));
            self.set_folder(folder, cx);
            self.trail_new();
            self.focus_input(window, cx);
        }
    }

    fn set_folder(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        self.folder = folder;
        self.facts = FolderFacts::default();
        self.refresh_facts(cx);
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
                self.set_folder(folder, cx);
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
        self.set_folder(Some(info.folder), cx);
        self.current = Some(info.id);
        self.load_saved_context(cx);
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
        let mut answered_at = None;
        for entry in entries {
            match entry {
                HistoryEntry::User { text, pictures, at } => {
                    self.finish_turn(answered_at.take());
                    self.turn_start = self.entries.len();
                    self.push(Entry::User {
                        text: text.into(),
                        pictures: pictures.into_iter().filter_map(transcript::to_image).collect(),
                        at,
                    });
                }
                HistoryEntry::Assistant { text, at } => {
                    answered_at = at;
                    self.push(Entry::Assistant(text));
                }
                HistoryEntry::Tool(call) => self.push_call(*call),
            }
        }
        self.finish_turn(answered_at);
        self.list.scroll_to_end();
    }

    fn push(&mut self, entry: Entry) {
        let end = self.entries.len();
        self.entries.push(entry);
        self.list.splice(end..end, 1);
    }

    fn remeasure(&self, index: usize) {
        self.list.remeasure_items(index..index + 1);
    }

    /// Las herramientas seguidas se agrupan en una sola entrada.
    fn push_call(&mut self, call: activity::ToolCall) {
        if !matches!(self.entries.last(), Some(Entry::Activity(_))) {
            self.push(Entry::Activity(Activity::default()));
        }
        if let Some(Entry::Activity(activity)) = self.entries.last_mut() {
            activity.push(call);
        }
        self.remeasure(self.entries.len() - 1);
    }

    /// Cierra una respuesta: archivos modificados, hora y botón para copiarla.
    fn finish_turn(&mut self, at: Option<Timestamp>) {
        let turn = &self.entries[self.turn_start..];
        let files = changed_files(turn);
        let answer = turn.iter().rev().find_map(|entry| match entry {
            Entry::Assistant(text) => Some(SharedString::from(text.clone())),
            _ => None,
        });
        if !files.is_empty() {
            self.push(Entry::Changes { files, open: false });
        }
        if let Some(text) = answer {
            self.push(Entry::Footer { text, at });
        }
    }

    fn notice(&mut self, text: impl Into<SharedString>, is_error: bool) {
        self.push(Entry::Notice { text: text.into(), is_error });
    }

    pub fn toggle_activity(&mut self, index: usize, call: Option<usize>, cx: &mut Context<Self>) {
        if let Some(Entry::Activity(activity)) = self.entries.get_mut(index) {
            activity.toggle(call);
            // Lo que se abre debe quedarse donde se ha pulsado, no saltar al final.
            self.list.pause_following_tail();
            self.remeasure(index);
            cx.notify();
        }
    }

    pub fn show_all_files(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Entry::Changes { open, .. }) = self.entries.get_mut(index) {
            *open = true;
            self.list.pause_following_tail();
            self.remeasure(index);
            cx.notify();
        }
    }

    fn close_session(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.take() {
            // El cierre espera a Claude Code: fuera del hilo de la interfaz para no congelarla.
            cx.background_spawn(async move { drop(session) }).detach();
        }
    }

    /// Cierra el proceso para que el próximo mensaje lo abra con las opciones nuevas.
    fn restart_session(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.take() else { return };
        self.events = None;
        let close = cx.background_spawn(async move { drop(session) });
        // Hasta que no se cierra, el chat consta como abierto y se seguiría en una copia.
        self.restarting = Some(cx.spawn(async move |this, cx| {
            close.await;
            let _ = this.update(cx, |this, cx| {
                this.restarting = None;
                cx.notify();
            });
        }));
    }

    /// Cierra el proceso y vacía la conversación.
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.events = None;
        self.close_session(cx);
        self.loading = None;
        self.current = None;
        // Las imágenes descodificadas se quedarían en memoria.
        for entry in self.entries.drain(..) {
            let pictures = match entry {
                Entry::User { pictures, .. } => pictures,
                Entry::Activity(activity) => activity.pictures,
                _ => continue,
            };
            for picture in pictures {
                picture.remove_asset(cx);
            }
        }
        self.turn_start = 0;
        self.list.reset(0);
        self.panel.clear();
        self.permissions.clear();
        self.answers.clear();
        self.moving_to = None;
        self.context_task = None;
        self.composer.context_loading = false;
        self.composer.context = None;
        self.composer.extra_folders.clear();
        // El permiso para trabajar sin preguntar se da a un chat, no a todos.
        self.composer.mode = "default".into();
        self.busy = false;
        self.stopping = false;
        cx.notify();
    }

    /// Empieza un chat en otra carpeta o, sin indicarla, en una propia.
    pub fn use_folder(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let same = match (&self.folder, &folder) {
            (Some(current), Some(folder)) => sidebar::same_folder(current, folder),
            (None, None) => true,
            _ => false,
        };
        if same || !self.can_leave(cx) {
            return;
        }
        self.reset(cx);
        self.set_folder(folder, cx);
        self.trail_new();
        self.focus_input(window, cx);
    }

    pub fn run_menu_action(&mut self, action: &menu::Action, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        action(self, window, cx);
    }

    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.menu.close();
        self.focus_input(window, cx);
        cx.notify();
    }

    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_leave(cx) {
            self.pick_paths(true, "Usar esta carpeta", window, cx, |this, mut paths, window, cx| {
                this.use_folder(Some(paths.remove(0)), window, cx);
            });
        }
    }

    /// Muestra el selector del sistema. No llama a `then` si se cancela.
    fn pick_paths(
        &mut self,
        folders: bool,
        prompt: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: !folders,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = choice.await else { return };
            if !paths.is_empty() {
                let _ = this.update_in(cx, |this, window, cx| then(this, paths, window, cx));
            }
        })
        .detach();
    }

    pub fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(false, "Añadir", window, cx, |this, paths, window, cx| {
            this.attach(&paths, window, cx);
        });
    }

    pub fn pick_extra_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_leave(cx) {
            self.pick_paths(true, "Dar acceso a esta carpeta", window, cx, |this, paths, _, cx| {
                this.composer.extra_folders.extend(paths);
                this.restart_session(cx);
                cx.notify();
            });
        }
    }

    pub fn remove_folder(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.can_leave(cx) {
            self.composer.extra_folders.remove(index);
            self.restart_session(cx);
            cx.notify();
        }
    }

    /// Adjunta imágenes y PDF; los demás archivos se mencionan con su ruta para que Claude los lea.
    fn attach(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        // Sin cuadro de mensaje, lo adjuntado aparecería después en otro chat.
        if self.orphan().is_some() {
            return;
        }
        let mut mentions = String::new();
        for path in paths {
            match Composer::read_attachment(path) {
                Some(Ok(attachment)) => self.composer.attachments.push(attachment),
                Some(Err(error)) => self.notice(error, true),
                None => mentions.push_str(&format!("@\"{}\" ", path.display())),
            }
        }
        if !mentions.is_empty() {
            self.composer.input.update(cx, |input, cx| {
                let text = input.value();
                let space = if text.is_empty() || text.ends_with(char::is_whitespace) { "" } else { " " };
                input.set_value(format!("{text}{space}{mentions}"), window, cx);
            });
        }
        self.focus_input(window, cx);
        cx.notify();
    }

    /// Devuelve si el portapapeles traía imágenes o archivos, que no se pegan como texto.
    pub fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let (name, image) = ("Imagen pegada".into(), Arc::new(image.clone()));
                    self.composer.attachments.push(Attachment::Picture { name, image });
                    handled = true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.attach(paths.paths(), window, cx);
                    handled = true;
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if handled {
            cx.notify();
        }
        handled
    }

    pub fn start_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.input.update(cx, |input, cx| input.set_value("/", window, cx));
        self.composer.text_changed();
        self.focus_input(window, cx);
        cx.notify();
    }

    pub fn move_command(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.composer.step_command(step, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub fn dismiss_commands(&mut self, cx: &mut Context<Self>) {
        if self.composer.dismiss(cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub fn compact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_message("/compact".into(), window, cx);
    }

    pub fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        // Con una sesión en marcha, el modo cambia cuando Claude Code lo confirma.
        match &mut self.session {
            Some(session) => session.ask(&Query::SetMode(mode)),
            None => self.composer.mode = mode,
        }
        cx.notify();
    }

    /// Sin modelo se usa el que tenga configurado Claude Code.
    pub fn set_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.ask(&Query::SetModel(model.clone().unwrap_or_else(|| "default".into())));
            session.ask(&Query::Applied);
        }
        self.composer.model = model.clone();
        self.change_settings(&|settings| settings.model = model.clone(), cx);
    }

    pub fn set_effort(&mut self, effort: String, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            session.ask(&Query::SetEffort(effort.clone()));
            session.ask(&Query::Applied);
        }
        self.composer.effort = Some(effort.clone());
        self.change_settings(&|settings| settings.effort = Some(effort.clone()), cx);
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.input.read(cx).value().trim().to_string();
        // Con la lista de comandos abierta, Intro completa el resaltado; otra vez Intro lo envía.
        if let Some(command) = self.composer.selected_command(cx)
            && text != format!("/{}", command.name)
        {
            self.composer.accept_command(&command.name, window, cx);
            return;
        }
        if self.permissions.front().is_some_and(|request| !protocol::questions(request).is_empty()) {
            if !text.is_empty() {
                self.answer_with_text(text, window, cx);
            }
            return;
        }
        self.send_message(text, window, cx);
    }

    fn send_message(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let nothing = text.is_empty() && self.composer.attachments.is_empty();
        if nothing || self.busy || self.loading.is_some() || self.restarting.is_some() {
            return;
        }
        let folder = match &self.folder {
            Some(folder) => folder.clone(),
            None => match new_scratch_folder() {
                Ok(folder) => {
                    self.set_folder(Some(folder.clone()), cx);
                    folder
                }
                Err(error) => {
                    self.notice(format!("No pude crear una carpeta para el chat: {error}"), true);
                    cx.notify();
                    return;
                }
            },
        };
        // El proceso se abre con el primer mensaje para no gastar memoria antes.
        if self.session.is_none() && !self.start_session(&folder, window, cx) {
            self.list.scroll_to_end();
            cx.notify();
            return;
        }
        let pictures = self.composer.pictures();
        if let Some(session) = &self.session {
            session.send(protocol::user_message(&text, &pictures));
        }
        self.composer.attachments.clear();
        self.composer.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_input(window, cx);
        let pictures = pictures.into_iter().filter_map(transcript::to_image).collect();
        self.turn_start = self.entries.len();
        self.push(Entry::User { text: text.into(), pictures, at: Some(Timestamp::now()) });
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.busy = true;
        self.stopping = false;
        cx.notify();
    }

    /// Abre Claude Code. Si no puede, explica por qué en la conversación.
    fn start_session(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !folder.is_dir() {
            self.notice(format!("La carpeta de este chat ya no existe: {}", folder.display()), true);
            return false;
        }
        let resume = self.current.clone().map(|id| {
            // Dos procesos escribiendo en el mismo registro lo estropearían.
            let fork = history::open_elsewhere().contains(&id);
            Resume { id, fork }
        });
        if resume.as_ref().is_some_and(|resume| resume.fork) {
            self.notice("Este chat está abierto en otro programa: sigues en una copia.", false);
        }
        let options = Options {
            model: self.composer.model.clone(),
            effort: self.composer.effort.clone(),
            mode: Some(self.composer.mode.clone()),
            extra_folders: self.composer.extra_folders.clone(),
            resume,
        };
        match Session::start(folder, &options) {
            Ok((mut session, incoming)) => {
                // Los comandos dependen de la carpeta.
                session.ask(&Query::Start);
                session.ask(&Query::Applied);
                session.ask(&Query::Context);
                self.session = Some(session);
                self.events = Some(cx.spawn_in(window, async move |this, cx| {
                    while let Ok(event) = incoming.recv().await {
                        let handled = this.update_in(cx, |this, window, cx| {
                            this.handle(event, cx);
                            this.finish_move(window, cx);
                        });
                        if handled.is_err() {
                            break;
                        }
                    }
                }));
                true
            }
            Err(error) => {
                self.notice(error, true);
                false
            }
        }
    }

    pub fn stop_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Interrumpir no contesta los permisos en espera: se rechazan antes.
        while !self.permissions.is_empty() {
            self.answer(false, cx);
        }
        if let Some(session) = &mut self.session {
            session.interrupt();
            self.stopping = true;
        }
        self.focus_input(window, cx);
        cx.notify();
    }

    /// Respuesta desde los botones.
    pub fn decide(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown_since.elapsed() >= READ_DELAY {
            self.answer(allow, cx);
        }
        self.focus_input(window, cx);
    }

    /// Los botones se quedan con el foco al pulsarlos; se devuelve para poder seguir escribiendo.
    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Un campo que no se dibuja no puede tener el foco: los atajos dejarían de llegar a la ventana.
        if self.orphan().is_some() {
            self.content_focus.focus(window, cx);
            return;
        }
        self.composer.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn answer(&mut self, allow: bool, cx: &mut Context<Self>) {
        if let Some(request) = self.permissions.pop_front() {
            if allow && let Some(folder) = app_tools::requested_folder(&request) {
                self.moving_to = Some(folder);
            }
            self.respond(protocol::permission_response(&request, allow), cx);
        }
    }

    /// Envía la respuesta a la petición que se acaba de quitar y da paso a la siguiente.
    fn respond(&mut self, response: serde_json::Value, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.send(response);
        }
        self.answers.clear();
        self.shown_since = Instant::now();
        cx.notify();
    }

    pub fn pick_option(
        &mut self,
        question: usize,
        option: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(questions) = self.permissions.front().map(protocol::questions) else { return };
        if self.shown_since.elapsed() < READ_DELAY || question >= questions.len() {
            return;
        }
        self.answers.resize(questions.len(), Vec::new());
        let marked = &mut self.answers[question];
        if !questions[question].multiple {
            *marked = vec![option];
        } else if let Some(index) = marked.iter().position(|other| *other == option) {
            marked.remove(index);
        } else {
            marked.push(option);
        }
        if questions.len() == 1 && !questions[0].multiple {
            self.send_answers(window, cx);
        }
        cx.notify();
    }

    pub fn send_answers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.answer_questions(None, cx);
        self.focus_input(window, cx);
    }

    /// Lo escrito contesta las preguntas que no tengan ninguna opción marcada.
    fn answer_with_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.answer_questions(Some(text), cx);
        self.composer.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_input(window, cx);
    }

    fn answer_questions(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let Some(request) = self.permissions.pop_front() else { return };
        let answers: Vec<_> = protocol::questions(&request)
            .into_iter()
            .enumerate()
            .map(|(index, question)| {
                let marked = self.answers.get(index).cloned().unwrap_or_default();
                let labels: Vec<_> = marked
                    .into_iter()
                    .filter_map(|option| question.options.get(option).map(|(label, _)| label.as_str()))
                    .collect();
                let answer =
                    if labels.is_empty() { text.clone().unwrap_or_default() } else { labels.join(", ") };
                (question.text, answer)
            })
            .collect();
        let shown = answers.iter().map(|(_, answer)| answer.as_str()).collect::<Vec<_>>().join("\n");
        self.respond(protocol::question_response(&request, &answers), cx);
        self.push(Entry::User { text: shown.into(), pictures: Vec::new(), at: Some(Timestamp::now()) });
    }

    fn ask_permission(&mut self, request: PermissionRequest) {
        if self.permissions.is_empty() {
            self.shown_since = Instant::now();
        }
        self.permissions.push_back(request);
    }

    /// Claude ya no espera la respuesta.
    fn withdraw_permission(&mut self, is_withdrawn: impl Fn(&PermissionRequest) -> bool) {
        self.permissions.retain(|request| !is_withdrawn(request));
        self.answers.clear();
        self.shown_since = Instant::now();
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Ready { model, session_id, mode } => {
                self.composer.applied.model = model;
                if !mode.is_empty() {
                    self.composer.mode = mode;
                }
                // Un chat nuevo o una copia estrenan identificador: siguen siendo el mismo sitio.
                self.trail.replace(Place::Saved(session_id.clone()));
                self.current = Some(session_id);
            }
            Event::Mode(mode) => self.composer.mode = mode,
            Event::Info(info) => self.composer.info = Arc::new(info),
            Event::Applied(Applied { model, effort }) => self.composer.applied = Applied { model, effort },
            Event::Context(context) => self.composer.context = context.or(self.composer.context.take()),
            Event::ChangeRejected(error) => {
                self.notice(format!("Claude Code no ha aceptado el cambio: {error}"), true);
            }
            // Si una consulta falla se conserva el último dato conocido.
            Event::Usage(usage) => self.usage = usage.or(self.usage.take()),
            Event::TextDelta(delta) => {
                if let Some(Entry::Assistant(text)) = self.entries.last_mut() {
                    text.push_str(&delta);
                    self.remeasure(self.entries.len() - 1);
                } else {
                    self.push(Entry::Assistant(delta));
                }
            }
            Event::ToolUse { id, name, input } => self.push_call(activity::ToolCall::new(id, name, input)),
            Event::ToolResult(result) => {
                let owner = self.entries.iter().rposition(
                    |entry| matches!(entry, Entry::Activity(activity) if activity.has(&result.id)),
                );
                if let Some(index) = owner
                    && let Entry::Activity(activity) = &mut self.entries[index]
                {
                    activity.finish(result);
                    self.remeasure(index);
                }
                if self.context_asked.elapsed() >= CONTEXT_AGE {
                    self.refresh_context(cx);
                }
            }
            Event::Permission(request) => self.ask_permission(request),
            Event::PermissionCancelled { request_id } => {
                self.withdraw_permission(|request| request.request_id == request_id);
            }
            Event::AppTool { request_id, message } => {
                match app_tools::receive(&request_id, &message, self.folder.as_deref()) {
                    app_tools::Action::Reply(reply) => {
                        if let Some(session) = &self.session {
                            session.send(reply);
                        }
                    }
                    app_tools::Action::Ask(request) => self.ask_permission(request),
                    app_tools::Action::Cancel(call) => {
                        self.withdraw_permission(|request| request.call.as_ref() == Some(&call));
                    }
                }
            }
            Event::UnsupportedRequest { request_id, subtype } => {
                if let Some(session) = &self.session {
                    session.send(protocol::unsupported_response(&request_id, &subtype));
                }
            }
            Event::TurnEnded { error } => {
                self.permissions.clear();
                self.answers.clear();
                if self.stopping {
                    self.notice("Detenido.", false);
                } else if let Some(error) = error {
                    self.notice(error, true);
                }
                self.finish_turn(Some(Timestamp::now()));
                self.busy = false;
                self.stopping = false;
                self.refresh_sessions(cx);
                self.refresh_facts(cx);
                self.refresh_usage(cx);
                self.refresh_context(cx);
                if self.panel.shows_changes() {
                    self.reload_changes(cx);
                }
            }
            Event::Exited { detail } => {
                self.close_session(cx);
                self.permissions.clear();
                self.answers.clear();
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

    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.panel.open_file(path, window, cx);
        cx.notify();
    }

    pub fn open_picture(&mut self, image: Arc<Image>, cx: &mut Context<Self>) {
        self.panel.open_picture(image);
        cx.notify();
    }

    pub fn open_changes(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder.clone() {
            self.panel.open_changes(folder, cx);
            cx.notify();
        }
    }

    /// Actualiza los cambios sin quitar de delante la pestaña que se esté leyendo.
    fn reload_changes(&mut self, cx: &mut Context<Self>) {
        let active = self.panel.active_target();
        if let Some(folder) = self.folder.clone() {
            self.panel.open_changes(folder, cx);
        }
        if let Some(active) = active {
            self.panel.activate(&active);
        }
    }

    pub fn open_tree(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = &self.folder {
            self.panel.open_tree(folder);
            cx.notify();
        }
    }

    pub fn open_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(Err(error)) = self.folder.as_deref().map(panel::open_terminal) {
            self.notice(format!("No pude abrir la terminal: {error}"), true);
            cx.notify();
        }
    }

    pub fn refresh_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.panel.active_target() {
            Some(Target::Changes) => self.open_changes(window, cx),
            Some(Target::File(path)) => self.open_file(path, window, cx),
            _ => {}
        }
    }

    /// Enlace de una respuesta: las páginas van al navegador y los archivos, al panel.
    pub fn open_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if ["https://", "http://", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) {
            cx.open_url(url);
            return;
        }
        let path = link_path(url);
        let path = self.folder.as_ref().map_or_else(|| path.clone(), |folder| folder.join(&path));
        self.open_file(path, window, cx);
    }

    /// Barra de título de la ventana: navegación sobre la columna de chats y título del chat.
    fn render_title_bar(
        &self,
        sidebar_visible: bool,
        narrow: bool,
        // Ancho del panel, si está abierto; nada si además tapa el chat.
        panel_width: Option<Option<Pixels>>,
        cx: &mut Context<Self>,
    ) -> TitleBar {
        let saved = self.current.as_deref().and_then(|id| self.sidebar.find(id));
        let title =
            saved.map_or_else(|| "Chat nuevo".into(), |session| SharedString::from(session.title.clone()));
        let menu = saved.map(|session| {
            div().occlude().child(
                icon_button("chat-menu", IconName::Ellipsis, icons::MEDIUM)
                    .dropdown_menu(sidebar::chat_menu(session, &self.settings, cx)),
            )
        });
        let arrow = |id: &'static str, icon, tooltip: &'static str, direction| {
            icon_button(id, icon, icons::LARGE)
                .tooltip(tooltip)
                .enabled(self.trail.peek(direction, |place| place.is_available(&self.sidebar)).is_some())
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(direction, window, cx)))
        };
        // Sin `occlude`, Windows trataría los botones como zona para arrastrar la ventana.
        let navigation = h_flex()
            .occlude()
            .gap_1()
            .child(
                icon_button("sidebar", IconName::PanelLeft, icons::LARGE)
                    .tooltip(if sidebar_visible { "Ocultar los chats" } else { "Mostrar los chats" })
                    .enabled(!narrow)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_open = !this.sidebar_open;
                        cx.notify();
                    })),
            )
            .child(arrow("back", IconName::ChevronLeft, "Chat anterior", Direction::Back))
            .child(arrow("forward", IconName::ChevronRight, "Chat siguiente", Direction::Forward));
        let details = h_flex().occlude().flex_shrink_0().child(
            icon_button("details", IconName::List, icons::LARGE)
                .tooltip("Detalles")
                .selected(self.details_open)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.details_open = !this.details_open;
                    cx.notify();
                })),
        );
        let panel_button = icon_button("panel", IconName::PanelRight, icons::LARGE)
            .tooltip(if self.panel.open { "Ocultar el panel" } else { "Cambios y archivos" })
            .selected(self.panel.open)
            .on_click(cx.listener(|this, _, _, cx| {
                this.panel.open = !this.panel.open;
                cx.notify();
            }));
        let expand = self.panel.open.then(|| {
            let (name, hint) = if self.panel.expanded {
                (IconName::Minimize2, "Reducir el panel")
            } else {
                (IconName::Maximize2, "Ampliar el panel")
            };
            icon_button("expand-panel", name, icons::MEDIUM).tooltip(hint).on_click(cx.listener(
                |this, _, _, cx| {
                    this.panel.expanded = !this.panel.expanded;
                    cx.notify();
                },
            ))
        });
        // Las pestañas van en la propia barra, encima de su panel.
        let panel_area = h_flex()
            .h_full()
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .when_some(panel_width, |area, width| {
                let area = match width {
                    Some(width) => area.w(width - px(WINDOW_CONTROLS)),
                    None => area.flex_1().min_w_0(),
                };
                area.border_l_1()
                    .border_color(rgb(palette::BORDER))
                    .child(self.panel.render_tabs(cx))
                    .child(div().flex_1())
            })
            .child(h_flex().occlude().gap_1().children(expand).child(panel_button));
        let chat_visible = !matches!(panel_width, Some(None));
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
                            .pl_3()
                            .pr_2()
                            .when(sidebar_visible, |area| {
                                area.w(px(sidebar::WIDTH))
                                    .bg(rgb(palette::SIDEBAR))
                                    .border_r_1()
                                    .border_color(rgb(palette::BORDER))
                            })
                            .child(navigation),
                    )
                    .when(chat_visible, |bar| {
                        bar.child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .px_4()
                                .gap_1()
                                .child(div().min_w_0().truncate().child(title))
                                .children(menu),
                        )
                        .child(details)
                    })
                    .child(panel_area),
            )
    }

    fn render_conversation(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat = cx.entity();
        let at_end = self.list.is_scrolled_to_end().unwrap_or(true);
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                list(self.list.clone(), move |index, _, cx| {
                    let this = chat.read(cx);
                    let entry = transcript::render(index, &this.entries[index], this.folder.as_ref(), &chat);
                    // Las filas de la lista no aplican los márgenes automáticos: hay que centrarlas desde fuera.
                    h_flex()
                        .w_full()
                        .justify_center()
                        .px_3()
                        .child(column(COLUMN).px(px(TEXT_INSET)).py(px(8.)).child(entry))
                        .into_any_element()
                })
                .size_full()
                .py_4(),
            )
            .when(!at_end, |area| {
                area.child(h_flex().absolute().bottom_2().left_0().w_full().justify_center().child(
                    button("to-end").small().icon(IconName::ArrowDown).tooltip("Ir al final").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.list.set_follow_mode(FollowMode::Tail);
                            this.list.scroll_to_end();
                            cx.notify();
                        }),
                    ),
                ))
            })
            .vertical_scrollbar(&self.list)
    }

    /// Lo que va en lugar del cuadro de mensaje cuando el chat no se puede continuar.
    fn render_orphan(session: SessionInfo, cx: &mut Context<Self>) -> Div {
        h_flex()
            .px_4()
            .py_3()
            .gap_4()
            .rounded_xl()
            .bg(rgb(palette::SURFACE))
            .border_1()
            .border_color(rgb(palette::SELECTED))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child("Solo lectura: no se encuentra la carpeta de este chat")
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette::MUTED))
                            .child(session.folder.display().to_string()),
                    ),
            )
            .child(button("move-orphan").outline().label("Elegir otra carpeta…").on_click(cx.listener({
                let id = session.id.clone();
                move |chat, _, window, cx| chat.pick_new_folder(id.clone(), window, cx)
            })))
            .child(button("delete-orphan").danger().label("Eliminar").on_click(cx.listener(
                move |chat, _, window, cx| {
                    chat.confirm_delete(session.clone(), window, cx);
                },
            )))
    }

    /// Chat nuevo: el cuadro de mensaje va en el centro.
    fn render_home(&self, composer: Div) -> Div {
        let greeting = match &self.user_name {
            Some(name) => format!("¿Qué hacemos hoy, {name}?"),
            None => "¿Qué hacemos hoy?".into(),
        };
        v_flex().flex_1().min_h_0().items_center().justify_center().px_3().child(
            column(HOME_COLUMN)
                .gap_6()
                .child(
                    h_flex()
                        .justify_center()
                        .font_family(palette::SERIF)
                        .text_size(px(32.))
                        .line_height(px(40.))
                        .child(greeting),
                )
                .child(composer),
        )
    }
}

/// Archivos modificados en una parte de la conversación.
fn changed_files(entries: &[Entry]) -> Vec<FileChange> {
    let calls = entries.iter().filter_map(|entry| match entry {
        Entry::Activity(activity) => Some(&activity.calls),
        _ => None,
    });
    activity::changes(calls.flatten())
}

/// Ruta de un enlace como `src/main.rs:42` o `file:///C:/a%20b.txt#L3`, sin la línea.
fn link_path(url: &str) -> PathBuf {
    let path = url.strip_prefix("file:///").unwrap_or(url);
    let path = path.split('#').next().unwrap_or_default();
    let mut path = path.replace("%20", " ");
    // Dos veces: puede llevar línea y columna. La letra de la unidad no es un número.
    for _ in 0..2 {
        if let Some((start, end)) = path.rsplit_once(':')
            && !end.is_empty()
            && end.chars().all(|c| c.is_ascii_digit() || c == '-')
        {
            path = start.to_string();
        }
    }
    PathBuf::from(path)
}

/// Columna centrada en la que va toda la conversación.
fn column(width: f32) -> Div {
    v_flex().w_full().max_w(px(width)).mx_auto()
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let narrow = width < px(NARROW);
        let sidebar_visible = self.sidebar_open && !narrow;
        let sidebar = sidebar_visible.then(|| {
            let account = usage_meter::Account {
                name: self.user_name.clone(),
                plan: self.composer.info.plan.clone().map(Into::into),
                usage: self.usage.clone(),
                loading: self.query_task.is_some(),
            };
            let usage = usage_meter::render(account, cx);
            self.sidebar
                .render(self.current.as_deref(), &self.search, &self.settings, usage, cx)
                .into_any_element()
        });
        let room = width - if sidebar_visible { px(sidebar::WIDTH) } else { px(0.) };
        // Si no caben los dos, el panel tapa el chat.
        let panel_only = self.panel.open && (self.panel.expanded || room < px(MIN_CHAT * 2.));
        let panel_width = (room * 0.45).round();
        let details_fit = room * if self.panel.open { 0.55 } else { 1. } >= px(MIN_CHAT + details::WIDTH);
        let details = (self.details_open && details_fit && !panel_only).then(|| {
            let details = Details {
                folder: self.folder.clone(),
                extra_folders: self.composer.extra_folders.clone(),
                branch: self.facts.branch.clone(),
                uncommitted: self.facts.uncommitted,
                instructions: self.facts.instructions.clone(),
                memory: self.facts.memory.clone(),
                files: changed_files(&self.entries),
            };
            details::render(details, cx).into_any_element()
        });
        let panel = self.panel.open.then(|| {
            self.panel.render(self.folder.as_ref(), self.facts.branch.as_ref(), cx).into_any_element()
        });
        let in_title = self.panel.open.then(|| (!panel_only).then_some(panel_width));
        let title_bar = self.render_title_bar(sidebar_visible, narrow, in_title, cx);

        let orphan = self.orphan().cloned();
        let home = self.entries.is_empty() && self.loading.is_none() && orphan.is_none();
        let state = ComposerState {
            busy: self.busy,
            stopping: self.stopping,
            can_compact: !self.busy && self.current.is_some(),
            started: self.current.is_some(),
            centered: home,
            folder: self.folder.clone(),
            recent_folders: self.sidebar.recent_folders(RECENT_FOLDERS),
            branch: self.facts.branch.clone(),
            viewport: window.viewport_size(),
        };
        let composer = match orphan {
            Some(session) => Self::render_orphan(session, cx),
            None => self.composer.render(state, cx),
        };
        let chat = v_flex().flex_1().min_w_0().h_full();
        let chat = if home {
            chat.child(self.render_home(composer))
        } else {
            let request = self
                .permissions
                .front()
                .cloned()
                .map(|request| request::render(&request, self.permissions.len() - 1, &self.answers, cx));
            chat.child(self.render_conversation(cx))
                .children(request.map(|request| div().px_3().child(column(COLUMN).pb_2().child(request))))
                .child(div().px_3().child(column(COLUMN).pb_3().child(composer)))
        };

        let content = h_flex()
            // Los campos no sueltan el foco por sí solos. Sin nada enfocado, los atajos no llegarían a la ventana.
            .track_focus(&self.content_focus)
            .w_full()
            .flex_1()
            .min_h_0()
            .items_start()
            .children(sidebar)
            .when(!panel_only, |row| row.child(chat))
            .children(details)
            .children(panel.map(|panel| {
                div()
                    .h_full()
                    .min_w_0()
                    .map(|area| if panel_only { area.flex_1() } else { area.w(panel_width).flex_shrink_0() })
                    .border_l_1()
                    .border_color(rgb(palette::BORDER))
                    .child(panel)
            }));

        let go = |direction| {
            cx.listener(move |this, _: &MouseDownEvent, window, cx| this.navigate(direction, window, cx))
        };
        v_flex()
            .size_full()
            .bg(rgb(palette::BACKGROUND))
            .text_color(rgb(palette::TEXT))
            .text_size(px(14.))
            .line_height(px(21.))
            .on_action(cx.listener(Self::focus_search))
            .on_action(cx.listener(|this, _: &NewChat, window, cx| this.new_chat(None, window, cx)))
            .on_action(cx.listener(|this, _: &OpenChanges, window, cx| this.open_changes(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFiles, window, cx| this.open_tree(window, cx)))
            .on_action(cx.listener(|this, _: &AttachFiles, window, cx| this.pick_files(window, cx)))
            // Botones laterales del ratón.
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), go(Direction::Back))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), go(Direction::Forward))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.attach(paths.paths(), window, cx);
            }))
            .child(self.scroll.layer())
            .child(title_bar)
            .child(content)
    }
}
