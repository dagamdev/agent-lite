//! La ventana: estado del chat, eventos de Claude Code y disposición de las columnas.

use std::{
    collections::HashMap,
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
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    composer::{Attachment, Composer, ComposerState, Draft, Setup, replace_text},
    conversation::{Conversation, HISTORY_LIMIT, Mark, changed_files},
    details::{self, Details},
    icons::{self, ButtonExt as _, IconName, button, icon_button},
    live::{self, Placement},
    menu::{self, Menu},
    palette,
    panel::{self, Panel, Target},
    request,
    sidebar::{self, Sidebar},
    smooth_scroll::SmoothScroll,
    transcript::{self, Entry, Live},
    usage_meter,
};
use claulite_core::{
    app_tools, git,
    history::{self, Index, SessionInfo},
    protocol::{self, Event, Query},
    session::{self, Options, Resume, SavedChat, Session},
    settings::{Settings, new_scratch_folder},
    time::Timestamp,
    trail::{Direction, Trail},
    usage::Usage,
};

actions!(claulite, [NewChat, FocusSearch, OpenChanges, OpenFiles, AttachFiles]);

/// Tiempo mínimo que un permiso debe estar a la vista antes de poder contestarlo. Claude pide el
/// siguiente en cuanto se responde, y un doble clic aprobaría algo que no se ha llegado a leer.
const READ_DELAY: Duration = Duration::from_millis(700);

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
/// Espera antes de calcular el contexto de un chat guardado, por si solo se está pasando por él.
const CONTEXT_DELAY: Duration = Duration::from_millis(400);

/// Mientras Claude trabaja solo cambia el tiempo que lleva; la animación va en `live`.
const TICK: Duration = Duration::from_secs(1);
/// Cada cuánto se busca en el disco un chat recién empezado que aún no sale en la lista.
const NEW_CHAT_AGE: Duration = Duration::from_secs(1);

/// Sitio al que se puede volver con las flechas.
#[derive(Clone, PartialEq)]
enum Place {
    New(Option<PathBuf>),
    /// Ya tiene mensajes, pero Claude Code aún no le ha dado identificador. Lleva su `key`.
    Started(u64),
    Saved(String),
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
    facts: FolderFacts,
    settings: Settings,
    pub sidebar: Sidebar,
    sidebar_open: bool,
    details_open: bool,
    pub panel: Panel,
    search: Entity<InputState>,
    usage: Option<Usage>,
    user_name: Option<SharedString>,
    /// Consulta con un proceso aparte, cuando no hay sesión.
    query_task: Option<Task<()>>,
    /// Última vez que se pidió el uso.
    usage_asked: Instant,
    scroll: SmoothScroll,
    /// Recibe el foco al pulsar fuera de un campo de texto.
    content_focus: FocusHandle,
    index: Arc<Mutex<Index>>,
    /// Lectura de la lista de chats.
    listing: Option<Task<()>>,
    /// Chats vistos, para las flechas de la barra de título.
    trail: Trail<Place>,
    /// El chat que se ve.
    shown: Conversation,
    /// Los que siguen trabajando sin verse, y los que han acabado así hasta que se abren.
    background: Vec<Conversation>,
    next_key: u64,
    /// Mensajes a medio escribir de chats en reposo. El de un chat nuevo no tiene identificador.
    drafts: HashMap<Option<String>, Draft>,
    /// Modelo indicado al arrancar. Vale hasta que se elige otro y no se guarda.
    model_override: Option<String>,
    pub composer: Composer,
    /// Animación de la línea que dice lo que hace, y el sitio en que va.
    pub live: Entity<live::Live>,
    placement: Placement,
    ticking: Option<Task<()>>,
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
                    let rows = this.composer.folder_rows(this.shown.folder.as_ref(), &recent, cx);
                    if let Some(action) = this.composer.menu.confirm(&rows) {
                        this.run_menu_action(&action, window, cx);
                    }
                    cx.notify();
                }
                _ => {}
            });
        let composer = Composer::new(input, Menu::new(folder_search, cx));
        let setup =
            Setup::new(model_override.clone().or_else(|| settings.model.clone()), settings.effort.clone());
        let placement = Placement::default();
        let mut chat = Self {
            trail: Trail::new(Place::New(folder.clone())),
            shown: Conversation::new(0, folder, setup),
            background: Vec::new(),
            next_key: 1,
            drafts: HashMap::new(),
            model_override,
            facts: FolderFacts::default(),
            settings,
            sidebar: Sidebar::default(),
            sidebar_open: true,
            details_open: false,
            panel: Panel::default(),
            search,
            usage: None,
            user_name: None,
            query_task: None,
            usage_asked: Instant::now(),
            scroll: SmoothScroll::default(),
            content_focus: cx.focus_handle(),
            index: Arc::default(),
            listing: None,
            composer,
            live: cx.new(|_| live::Live::new(placement.clone())),
            placement,
            ticking: None,
            _subscriptions: [input_events, search_events, folder_events, activation],
        };
        chat.refresh_sessions(cx);
        chat.refresh_facts(cx);
        chat.query_without_session(&[Query::Info, Query::Applied, Query::Usage], cx);
        chat.load_user_name(cx);
        // Al salir sí se espera, para que el chat quede bien cerrado.
        cx.on_app_quit(|chat, _| {
            let all = std::iter::once(&mut chat.shown).chain(&mut chat.background);
            session::close_all(all.filter_map(|talk| talk.session.take()).collect());
            async {}
        })
        .detach();
        chat
    }

    /// El chat con esa clave, se vea o no. Nada si ya se ha olvidado.
    fn find(&mut self, key: u64) -> Option<&mut Conversation> {
        std::iter::once(&mut self.shown).chain(&mut self.background).find(|talk| talk.key == key)
    }

    /// Chat vacío con las preferencias actuales.
    fn blank(&mut self, folder: Option<PathBuf>) -> Conversation {
        let model = self.model_override.clone().or_else(|| self.settings.model.clone());
        let last = &self.shown.setup;
        let setup = Setup {
            // Los comandos pueden cambiar con la carpeta; los corrige su proceso al abrirse.
            info: last.info.clone(),
            applied: last.applied.clone(),
            default_effort: last.default_effort.clone(),
            ..Setup::new(model, self.settings.effort.clone())
        };
        let key = self.next_key;
        self.next_key += 1;
        Conversation::new(key, folder, setup)
    }

    /// Pasa a mostrar otro chat. El que se veía sigue en segundo plano si tiene algo en marcha.
    fn show(&mut self, next: Conversation, window: &mut Window, cx: &mut Context<Self>) {
        let mut left = std::mem::replace(&mut self.shown, next);
        left.draft = Draft {
            text: self.composer.input.read(cx).value(),
            attachments: std::mem::take(&mut self.composer.attachments),
        };
        if left.is_active() {
            self.background.push(left);
        } else {
            self.discard(left, cx);
        }

        let talk = &mut self.shown;
        talk.unseen = false;
        // Un permiso que esperaba se ve ahora por primera vez.
        talk.shown_since = Instant::now();
        let mut draft = std::mem::take(&mut talk.draft);
        if draft.is_empty() {
            draft = self.drafts.remove(&talk.id).unwrap_or_default();
        }
        self.composer.attachments = draft.attachments;
        self.composer.input.update(cx, |input, cx| {
            if input.value() != draft.text {
                replace_text(input, draft.text, window, cx);
            }
        });
        self.composer.text_changed();
        self.panel.clear();
        self.facts = FolderFacts::default();
        self.refresh_facts(cx);
        self.sync_working(cx);
        cx.notify();
    }

    /// Olvida un chat en reposo: al volver a abrirlo se lee su registro.
    fn discard(&mut self, mut talk: Conversation, cx: &mut Context<Self>) {
        if let Some(session) = talk.session.take() {
            close_session(session, cx);
        }
        talk.free_pictures(cx);
        if !talk.draft.is_empty() {
            self.drafts.insert(talk.id.take(), talk.draft);
        }
    }

    /// Olvida los chats que no se ven y ya no tienen nada pendiente.
    fn prune(&mut self, cx: &mut Context<Self>) {
        let done =
            self.background.extract_if(.., |talk| !talk.is_active() && !talk.unseen).collect::<Vec<_>>();
        for talk in done {
            self.discard(talk, cx);
        }
    }

    /// Estado de los chats que no están en reposo.
    fn marks(&self) -> HashMap<&str, Mark> {
        std::iter::once(&self.shown)
            .chain(&self.background)
            .filter_map(|talk| Some((talk.id.as_deref()?, talk.mark()?)))
            .collect()
    }

    /// Si Claude está trabajando en un chat guardado, avisa de que hay que detenerlo antes de tocar su registro.
    fn is_free(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shown.id.as_deref() == Some(id) {
            return self.can_change(cx);
        }
        let busy = self.background.iter().any(|talk| talk.busy && talk.id.as_deref() == Some(id));
        if busy {
            let text = "Claude está trabajando en ese chat. Ábrelo y pulsa «Detener» antes de continuar.";
            window.push_notification(Notification::warning(text), cx);
        }
        !busy
    }

    /// Animación y tiempo de la línea que dice lo que hace Claude: solo mientras trabaje en el chat que se ve.
    fn sync_working(&mut self, cx: &mut Context<Self>) {
        let busy = self.shown.busy;
        self.live.update(cx, |live, cx| live.set_running(busy, cx));
        if busy == self.ticking.is_some() {
            return;
        }
        self.ticking = busy.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
    }

    /// Vuelve a leer la lista de chats sin detener la interfaz.
    fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        let index = self.index.clone();
        let scan = cx
            .background_spawn(async move { index.lock().map(|mut index| index.scan()).unwrap_or_default() });
        self.listing = Some(cx.spawn(async move |this, cx| {
            let sessions = scan.await;
            let unlisted = this.update(cx, |this, cx| {
                let was_orphan = this.orphan().is_some();
                this.sidebar.set_sessions(sessions, &this.settings);
                if was_orphan && this.orphan().is_none() && this.shown.id.is_some() {
                    this.refresh_facts(cx);
                    this.load_saved_context(cx);
                }
                cx.notify();
                this.has_unlisted()
            });
            // Un chat recién empezado no está en la lista hasta que Claude Code escribe su registro.
            if matches!(unlisted, Ok(true)) {
                cx.background_executor().timer(NEW_CHAT_AGE).await;
                let _ = this.update(cx, |this, cx| this.refresh_sessions(cx));
            }
        }));
    }

    fn has_unlisted(&self) -> bool {
        std::iter::once(&self.shown)
            .chain(&self.background)
            .filter(|talk| talk.busy)
            .any(|talk| talk.id.as_deref().is_some_and(|id| self.sidebar.find(id).is_none()))
    }

    /// El chat que se ve, si su carpeta ya no existe y por eso solo se puede leer.
    fn orphan(&self) -> Option<&SessionInfo> {
        self.sidebar.find(self.shown.id.as_deref()?).filter(|session| session.orphan)
    }

    /// Rama, instrucciones y memoria de la carpeta actual.
    fn refresh_facts(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.shown.folder.clone() else {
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
                if this.shown.folder.as_ref() == Some(&folder) {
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
                    let setup = &mut this.shown.setup;
                    if let Event::Applied(applied) = &event {
                        setup.default_effort = applied.effort.clone();
                    }
                    match event {
                        Event::Usage(usage) => this.set_usage(usage),
                        // Si ya tiene su proceso, lo que dice él es más exacto.
                        event if this.shown.session.is_none() => this.shown.handle(event),
                        _ => {}
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Si una consulta falla se conserva el último dato conocido.
    fn set_usage(&mut self, usage: Option<Usage>) {
        self.usage = usage.or(self.usage.take());
    }

    /// Consulta el uso del plan. Con un chat en marcha se lo pregunta a su proceso, para no abrir otro.
    pub fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_asked = Instant::now();
        match &mut self.shown.session {
            Some(session) => session.ask(&Query::Usage),
            // Si la primera consulta falló, aún faltan los modelos.
            None if self.shown.setup.info.models.is_empty() => {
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
        let talk = &mut self.shown;
        if !talk.ask_context() && talk.setup.context.is_none() && talk.context_task.is_none() {
            self.load_saved_context(cx);
        }
    }

    /// Calcula el contexto del chat que se ve sin reanudarlo de verdad.
    fn load_saved_context(&mut self, cx: &mut Context<Self>) {
        let talk = &mut self.shown;
        let (Some(folder), Some(id)) = (talk.folder.clone(), talk.id.clone()) else { return };
        if !folder.is_dir() {
            return;
        }
        talk.setup.context_loading = true;
        let (key, chat) = (talk.key, SavedChat { folder, id });
        talk.context_task = Some(cx.spawn(async move |this, cx| {
            // Al cambiar de chat se suelta esta tarea y no llega a abrirse ningún proceso.
            cx.background_executor().timer(CONTEXT_DELAY).await;
            let fetch =
                cx.background_executor().spawn(async move { session::fetch(&[Query::Context], Some(&chat)) });
            let events = fetch.await;
            let _ = this.update(cx, |this, cx| {
                let Some(talk) = this.find(key) else { return };
                talk.context_task = None;
                talk.setup.context_loading = false;
                // Si ya se envió un mensaje, el dato de la sesión es más reciente.
                if talk.session.is_none() {
                    events.into_iter().for_each(|event| talk.handle(event));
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
        if !self.is_free(&info.id, window, cx) {
            return;
        }
        let mut closing = None;
        if self.shown.id.as_ref() == Some(&info.id) {
            closing = self.shown.session.take();
            self.new_chat(None, window, cx);
        }
        if let Some(index) = self.background_index(&info.id) {
            let mut talk = self.background.remove(index);
            closing = closing.or(talk.session.take());
            self.discard(talk, cx);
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
                    this.drafts.remove(&Some(id.clone()));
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

    fn background_index(&self, id: &str) -> Option<usize> {
        self.background.iter().position(|talk| talk.id.as_deref() == Some(id))
    }

    /// Elige a mano la carpeta en la que debe continuar un chat.
    pub fn pick_new_folder(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_paths(true, "Mover aquí", window, cx, move |this, mut paths, window, cx| {
            if this.is_free(&id, window, cx) {
                this.move_chat(id, paths.remove(0), window, cx);
            }
        });
    }

    /// Hace que un chat guardado continúe en otra carpeta. No debe haber una respuesta en curso.
    fn move_chat(&mut self, id: String, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (mut closing, mut key) = (None, None);
        let open = std::iter::once(&mut self.shown).chain(&mut self.background);
        if let Some(talk) = open.into_iter().find(|talk| talk.id.as_ref() == Some(&id)) {
            if talk.restarting {
                return;
            }
            closing = talk.session.take();
            talk.events = None;
            // Impide enviar mensajes hasta que el chat esté en su sitio.
            talk.restarting = true;
            key = Some(talk.key);
        }
        let index = self.index.clone();
        let relocate = cx.background_spawn({
            let folder = folder.clone();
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
        cx.spawn_in(window, async move |this, cx| {
            let result = relocate.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(talk) = key.and_then(|key| this.find(key)) {
                    talk.restarting = false;
                }
                match result {
                    Ok(sessions) => {
                        this.sidebar.set_sessions(sessions, &this.settings);
                        if let Some(key) = key {
                            this.enter_folder(key, folder, window, cx);
                        }
                    }
                    Err(error) => {
                        let error = format!("No pude mover el chat: {error}");
                        window.push_notification(Notification::error(error), cx);
                    }
                }
                this.prune(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Un chat abierto ya está en otra carpeta: pone al día lo que depende de ella.
    fn enter_folder(&mut self, key: u64, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.find(key) else { return };
        talk.notice(format!("El chat continúa en {}", folder.display()), false);
        talk.list.scroll_to_end();
        talk.folder = Some(folder.clone());
        if self.shown.key != key {
            return;
        }
        self.panel.change_folder(&folder);
        self.set_folder(Some(folder), cx);
        if self.panel.shows_changes() {
            self.reload_changes(cx);
        }
        self.load_saved_context(cx);
        self.focus_input(window, cx);
    }

    /// Cambiar las opciones del chat que se ve cierra su proceso, así que no se permite a mitad de una respuesta.
    fn can_change(&mut self, cx: &mut Context<Self>) -> bool {
        if self.shown.busy {
            self.shown.notice("Claude está trabajando. Pulsa «Detener» antes de continuar.", false);
            self.shown.list.scroll_to_end();
            cx.notify();
        }
        !self.shown.busy
    }

    pub fn new_chat(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        // La carpeta de un chat sin proyecto es solo suya: el siguiente estrena otra.
        let reusable = |folder: &PathBuf| !sidebar::is_scratch(folder) && folder.is_dir();
        let folder = folder.or(self.shown.folder.clone().filter(reusable));
        self.show_new(folder, window, cx);
        self.trail_new();
    }

    fn show_new(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let talk = self.blank(folder);
        self.show(talk, window, cx);
        self.focus_input(window, cx);
    }

    fn set_folder(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        self.shown.folder = folder;
        self.facts = FolderFacts::default();
        self.refresh_facts(cx);
    }

    /// Apunta que se está en un chat nuevo. Si ya se estaba en otro sin empezar, lo sustituye.
    fn trail_new(&mut self) {
        let place = Place::New(self.shown.folder.clone());
        match self.trail.current() {
            Place::New(_) => self.trail.replace(place),
            _ => self.trail.visit(place),
        }
    }

    /// Un chat guardado puede haberse borrado desde que se vio.
    fn is_available(&self, place: &Place) -> bool {
        match place {
            Place::New(_) => true,
            Place::Started(key) => self.background.iter().any(|talk| talk.key == *key),
            Place::Saved(id) => self.sidebar.find(id).is_some() || self.background_index(id).is_some(),
        }
    }

    /// Va al chat visto antes o después del actual.
    fn navigate(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = self.trail.peek(direction, |place| self.is_available(place)).cloned() else {
            return;
        };
        self.trail.go(direction, |other| *other == place);
        match place {
            Place::New(folder) => self.show_new(folder, window, cx),
            Place::Started(key) => {
                if let Some(index) = self.background.iter().position(|talk| talk.key == key) {
                    self.bring_back(index, window, cx);
                }
            }
            Place::Saved(id) => self.show_chat(&id, window, cx),
        }
    }

    pub fn open(&mut self, info: SessionInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.id.as_ref() != Some(&info.id) {
            self.trail.visit(Place::Saved(info.id.clone()));
            self.show_chat(&info.id, window, cx);
        }
    }

    /// Muestra un chat que estaba en segundo plano, tal como está.
    fn bring_back(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let talk = self.background.remove(index);
        self.show(talk, window, cx);
        if self.shown.session.is_none() {
            self.load_saved_context(cx);
        }
        self.focus_input(window, cx);
    }

    fn show_chat(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.background_index(id) {
            self.bring_back(index, window, cx);
            return;
        }
        let Some(info) = self.sidebar.find(id).cloned() else { return };
        let mut talk = self.blank(Some(info.folder));
        talk.id = Some(info.id);
        let key = talk.key;
        let load = cx.background_spawn(async move { history::load(&info.path, HISTORY_LIMIT) });
        talk.loading = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await;
            let _ = this.update(cx, |this, cx| {
                let Some(talk) = this.find(key) else { return };
                talk.loading = None;
                match loaded {
                    Ok((entries, truncated)) => talk.show_history(entries, truncated),
                    Err(error) => talk.notice(format!("No pude leer este chat: {error}"), true),
                }
                cx.notify();
            });
        }));
        self.show(talk, window, cx);
        self.load_saved_context(cx);
        self.focus_input(window, cx);
    }

    /// Cierra el proceso de un chat en reposo; el próximo mensaje abre otro, con las opciones que tenga entonces.
    fn close_process(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(talk) = self.find(key) else { return };
        let Some(session) = talk.session.take() else { return };
        talk.events = None;
        // Hasta que no se cierra, el chat consta como abierto y se seguiría en una copia.
        talk.restarting = true;
        let close = cx.background_spawn(async move { drop(session) });
        cx.spawn(async move |this, cx| {
            close.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(talk) = this.find(key) {
                    talk.restarting = false;
                }
                this.prune(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_activity(&mut self, index: usize, call: Option<usize>, cx: &mut Context<Self>) {
        self.shown.toggle_activity(index, call);
        cx.notify();
    }

    pub fn toggle_plan(&mut self, index: usize, cx: &mut Context<Self>) {
        self.shown.toggle_plan(index);
        cx.notify();
    }

    pub fn show_all_files(&mut self, index: usize, cx: &mut Context<Self>) {
        self.shown.show_all_files(index);
        cx.notify();
    }

    /// Empieza un chat en otra carpeta o, sin indicarla, en una propia.
    pub fn use_folder(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let same = match (&self.shown.folder, &folder) {
            (Some(current), Some(folder)) => sidebar::same_folder(current, folder),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.show_new(folder, window, cx);
            self.trail_new();
        }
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
        self.pick_paths(true, "Usar esta carpeta", window, cx, |this, mut paths, window, cx| {
            this.use_folder(Some(paths.remove(0)), window, cx);
        });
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
        if !self.can_change(cx) {
            return;
        }
        let key = self.shown.key;
        self.pick_paths(true, "Dar acceso a esta carpeta", window, cx, move |this, paths, _, cx| {
            // El acceso es para el chat en el que se pidió.
            if this.shown.key == key && this.can_change(cx) {
                this.shown.setup.extra_folders.extend(paths);
                this.close_process(key, cx);
                cx.notify();
            }
        });
    }

    pub fn remove_folder(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.can_change(cx) {
            self.shown.setup.extra_folders.remove(index);
            self.close_process(self.shown.key, cx);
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
                Some(Err(error)) => self.shown.notice(error, true),
                None => mentions.push_str(&format!("@\"{}\" ", path.display())),
            }
        }
        if !mentions.is_empty() {
            self.composer.input.update(cx, |input, cx| {
                let text = input.value();
                let space = if text.is_empty() || text.ends_with(char::is_whitespace) { "" } else { " " };
                replace_text(input, format!("{text}{space}{mentions}"), window, cx);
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
        self.composer.input.update(cx, |input, cx| replace_text(input, "/", window, cx));
        self.composer.text_changed();
        self.focus_input(window, cx);
        cx.notify();
    }

    pub fn move_command(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.composer.step_command(step, &self.shown.setup.info, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub fn dismiss_commands(&mut self, cx: &mut Context<Self>) {
        if self.composer.dismiss(&self.shown.setup.info, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub fn compact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_message("/compact".into(), window, cx);
    }

    pub fn set_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        // Con una sesión en marcha, el modo cambia cuando Claude Code lo confirma.
        match &mut self.shown.session {
            Some(session) => session.ask(&Query::SetMode(mode)),
            None => self.shown.setup.mode = mode,
        }
        cx.notify();
    }

    /// Sin modelo se usa el que tenga configurado Claude Code.
    pub fn set_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.shown.session {
            session.ask(&Query::SetModel(model.clone().unwrap_or_else(|| "default".into())));
            session.ask(&Query::Applied);
        }
        self.shown.setup.model = model.clone();
        self.model_override = None;
        self.change_settings(&|settings| settings.model = model.clone(), cx);
    }

    pub fn set_effort(&mut self, effort: String, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.shown.session {
            session.ask(&Query::SetEffort(effort.clone()));
            session.ask(&Query::Applied);
        }
        self.shown.setup.effort = Some(effort.clone());
        self.change_settings(&|settings| settings.effort = Some(effort.clone()), cx);
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.input.read(cx).value().trim().to_string();
        // Con la lista de comandos abierta, Intro completa el resaltado; otra vez Intro lo envía.
        if let Some(command) = self.composer.selected_command(&self.shown.setup.info, cx)
            && text != format!("/{}", command.name)
        {
            self.composer.accept_command(&command.name, window, cx);
            return;
        }
        if self.shown.permissions.front().is_some_and(|request| !protocol::questions(request).is_empty()) {
            if !text.is_empty() {
                self.answer_with_text(text, window, cx);
            }
            return;
        }
        self.send_message(text, window, cx);
    }

    fn send_message(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let nothing = text.is_empty() && self.composer.attachments.is_empty();
        if nothing || self.shown.is_active() || self.shown.loading.is_some() {
            return;
        }
        let folder = match &self.shown.folder {
            Some(folder) => folder.clone(),
            None => match new_scratch_folder() {
                Ok(folder) => {
                    self.set_folder(Some(folder.clone()), cx);
                    folder
                }
                Err(error) => {
                    self.shown.notice(format!("No pude crear una carpeta para el chat: {error}"), true);
                    cx.notify();
                    return;
                }
            },
        };
        // El proceso se abre con el primer mensaje para no gastar memoria antes.
        if self.shown.session.is_none() && !self.start_session(&folder, window, cx) {
            self.shown.list.scroll_to_end();
            cx.notify();
            return;
        }
        let pictures = self.composer.pictures();
        if let Some(session) = &self.shown.session {
            session.send(protocol::user_message(&text, &pictures));
        }
        self.composer.attachments.clear();
        self.composer.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_input(window, cx);
        let pictures = pictures.into_iter().filter_map(transcript::to_image).collect();
        self.shown.start_turn(text.into(), pictures);
        if self.shown.id.is_none() {
            self.trail.replace(Place::Started(self.shown.key));
        }
        self.sync_working(cx);
        cx.notify();
    }

    /// Abre Claude Code. Si no puede, explica por qué en la conversación.
    fn start_session(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !folder.is_dir() {
            self.shown.notice(format!("La carpeta de este chat ya no existe: {}", folder.display()), true);
            return false;
        }
        let resume = self.shown.id.clone().map(|id| {
            // Dos procesos escribiendo en el mismo registro lo estropearían.
            let fork = history::open_elsewhere().contains(&id);
            Resume { id, fork }
        });
        if resume.as_ref().is_some_and(|resume| resume.fork) {
            self.shown.notice("Este chat está abierto en otro programa: sigues en una copia.", false);
        }
        let options = Options {
            model: self.shown.setup.model.clone(),
            effort: self.shown.setup.effort.clone(),
            mode: Some(self.shown.setup.mode.clone()),
            extra_folders: self.shown.setup.extra_folders.clone(),
            resume,
        };
        match Session::start(folder, &options) {
            Ok((mut session, incoming)) => {
                // Los comandos dependen de la carpeta.
                session.ask(&Query::Start);
                session.ask(&Query::Applied);
                session.ask(&Query::Context);
                let key = self.shown.key;
                self.shown.session = Some(session);
                self.shown.events = Some(cx.spawn_in(window, async move |this, cx| {
                    while let Ok(event) = incoming.recv().await {
                        let handled =
                            this.update_in(cx, |this, window, cx| this.handle(key, event, window, cx));
                        if handled.is_err() {
                            break;
                        }
                    }
                }));
                true
            }
            Err(error) => {
                self.shown.notice(error, true);
                false
            }
        }
    }

    pub fn stop_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Interrumpir no contesta los permisos en espera: se rechazan antes.
        while !self.shown.permissions.is_empty() {
            self.answer(false, cx);
        }
        if let Some(session) = &mut self.shown.session {
            session.interrupt();
            self.shown.stopping = true;
        }
        self.focus_input(window, cx);
        cx.notify();
    }

    /// Respuesta desde los botones.
    pub fn decide(&mut self, allow: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.shown_since.elapsed() >= READ_DELAY {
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
        if let Some(request) = self.shown.permissions.pop_front() {
            if allow && let Some(folder) = app_tools::requested_folder(&request) {
                self.shown.moving_to = Some(folder);
            }
            self.respond(protocol::permission_response(&request, allow), cx);
        }
    }

    /// Envía la respuesta a la petición que se acaba de quitar y da paso a la siguiente.
    fn respond(&mut self, response: serde_json::Value, cx: &mut Context<Self>) {
        if let Some(session) = &self.shown.session {
            session.send(response);
        }
        self.shown.answers.clear();
        self.shown.shown_since = Instant::now();
        cx.notify();
    }

    pub fn pick_option(
        &mut self,
        question: usize,
        option: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(questions) = self.shown.permissions.front().map(protocol::questions) else { return };
        if self.shown.shown_since.elapsed() < READ_DELAY || question >= questions.len() {
            return;
        }
        self.shown.answers.resize(questions.len(), Vec::new());
        let marked = &mut self.shown.answers[question];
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
        let Some(request) = self.shown.permissions.pop_front() else { return };
        let answers: Vec<_> = protocol::questions(&request)
            .into_iter()
            .enumerate()
            .map(|(index, question)| {
                let marked = self.shown.answers.get(index).cloned().unwrap_or_default();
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
        self.shown.push(Entry::User { text: shown.into(), pictures: Vec::new(), at: Some(Timestamp::now()) });
    }

    /// Lo que dice el proceso de un chat, se vea o no.
    fn handle(&mut self, key: u64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        if let Event::Usage(usage) = event {
            self.set_usage(usage);
            cx.notify();
            return;
        }
        let shown = self.shown.key == key;
        let exited = matches!(event, Event::Exited { .. });
        let ended = exited || matches!(event, Event::TurnEnded { .. });
        let Some(talk) = self.find(key) else { return };
        let (mark, old_id) = (talk.mark(), talk.id.clone());
        talk.handle(event);
        talk.unseen |= ended && !shown;
        let (new_mark, id) = (talk.mark(), talk.id.clone());

        let renamed = id != old_id;
        if renamed && let Some(id) = id.clone() {
            // Un chat nuevo o una copia estrenan identificador: siguen siendo el mismo sitio.
            self.trail.rename(&old_id.map_or(Place::Started(key), Place::Saved), Place::Saved(id));
        }
        if ended || renamed {
            self.refresh_sessions(cx);
        }
        if ended {
            self.finish_turn(key, exited, window, cx);
        }
        // Sin identificador no sale en la lista: solo se llega a él con las flechas.
        if ended && !shown && id.is_none() {
            let text = "Un chat nuevo se ha cerrado antes de empezar. Con la flecha «Chat anterior» puedes ver por qué.";
            window.push_notification(Notification::error(text), cx);
        }
        // Lo que escribe un chat que no se ve no cambia nada en la ventana.
        if shown || new_mark != mark || ended {
            cx.notify();
        }
    }

    /// Lo que toca al acabar una respuesta, además de lo que ya ha apuntado el propio chat.
    fn finish_turn(&mut self, key: u64, exited: bool, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown.key == key;
        let Some(talk) = self.find(key) else { return };
        if exited && let Some(session) = talk.session.take() {
            close_session(session, cx);
        }
        match (talk.moving_to.take(), talk.id.clone()) {
            (Some(folder), Some(id)) => self.move_chat(id, folder, window, cx),
            // Sin verse ni trabajar, su proceso solo ocuparía memoria.
            _ if !shown => self.close_process(key, cx),
            _ => {
                talk.ask_context();
            }
        }
        if shown {
            self.sync_working(cx);
            self.refresh_facts(cx);
            if self.panel.shows_changes() {
                self.reload_changes(cx);
            }
        }
        self.refresh_usage(cx);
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
        if let Some(folder) = self.shown.folder.clone() {
            self.panel.open_changes(folder, cx);
            cx.notify();
        }
    }

    /// Actualiza los cambios sin quitar de delante la pestaña que se esté leyendo.
    fn reload_changes(&mut self, cx: &mut Context<Self>) {
        let active = self.panel.active_target();
        if let Some(folder) = self.shown.folder.clone() {
            self.panel.open_changes(folder, cx);
        }
        if let Some(active) = active {
            self.panel.activate(&active);
        }
    }

    pub fn open_tree(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = &self.shown.folder {
            self.panel.open_tree(folder);
            cx.notify();
        }
    }

    pub fn open_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(Err(error)) = self.shown.folder.as_deref().map(panel::open_terminal) {
            self.shown.notice(format!("No pude abrir la terminal: {error}"), true);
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
        let path = self.shown.folder.as_ref().map_or_else(|| path.clone(), |folder| folder.join(&path));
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
        let saved = self.shown.id.as_deref().and_then(|id| self.sidebar.find(id));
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
                .enabled(self.trail.peek(direction, |place| self.is_available(place)).is_some())
                .on_click(cx.listener(move |this, _, window, cx| this.navigate(direction, window, cx)))
        };
        let hidden_mark = self.background.iter().filter(|_| !sidebar_visible).filter_map(Conversation::mark);
        let hidden_mark = hidden_mark.max_by_key(|mark| match mark {
            Mark::Working => 0,
            Mark::Finished => 1,
            Mark::Waiting => 2,
        });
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
            // Sin la lista a la vista, lo que pasa en los demás chats se resume aquí.
            .children(hidden_mark.map(|mark| {
                div().id("hidden-mark").p_1().child(live::mark_dot(mark)).tooltip(move |window, cx| {
                    Tooltip::new(format!("En otro chat: {}", sidebar::mark_label(mark))).build(window, cx)
                })
            }))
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
        let at_end = self.shown.list.is_scrolled_to_end().unwrap_or(true);
        div()
            .flex_1()
            .min_h_0()
            .relative()
            .child(
                list(self.shown.list.clone(), move |index, _, cx| {
                    let this = chat.read(cx);
                    let talk = &this.shown;
                    let activity = talk.live_activity();
                    let entry = match talk.entries.get(index) {
                        // Se dibuja en la última fila.
                        Some(_) if activity.is_some_and(|(live, _)| live == index) => {
                            return Empty.into_any_element();
                        }
                        Some(entry) => transcript::render(index, entry, talk.folder.as_ref(), &chat),
                        None if talk.busy => {
                            let live = Live {
                                text: talk.doing(),
                                elapsed: talk.working_since.elapsed(),
                                placement: this.placement.clone(),
                            };
                            transcript::render_tail(talk.plan.as_ref(), &live, activity, &chat)
                        }
                        None => return Empty.into_any_element(),
                    };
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
                            this.shown.list.set_follow_mode(FollowMode::Tail);
                            this.shown.list.scroll_to_end();
                            cx.notify();
                        }),
                    ),
                ))
            })
            .vertical_scrollbar(&self.shown.list)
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

/// El cierre espera a Claude Code: va fuera del hilo de la interfaz para no congelarla.
fn close_session(session: Session, cx: &App) {
    cx.background_spawn(async move { drop(session) }).detach();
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
        self.placement.clear();
        let width = window.viewport_size().width;
        let narrow = width < px(NARROW);
        let sidebar_visible = self.sidebar_open && !narrow;
        let sidebar = sidebar_visible.then(|| {
            let account = usage_meter::Account {
                name: self.user_name.clone(),
                plan: self.shown.setup.info.plan.clone().map(Into::into),
                usage: self.usage.clone(),
                loading: self.query_task.is_some(),
            };
            let usage = usage_meter::render(account, cx);
            self.sidebar
                .render(self.shown.id.as_deref(), &self.marks(), &self.search, &self.settings, usage, cx)
                .into_any_element()
        });
        let room = width - if sidebar_visible { px(sidebar::WIDTH) } else { px(0.) };
        // Si no caben los dos, el panel tapa el chat.
        let panel_only = self.panel.open && (self.panel.expanded || room < px(MIN_CHAT * 2.));
        let panel_width = (room * 0.45).round();
        let details_fit = room * if self.panel.open { 0.55 } else { 1. } >= px(MIN_CHAT + details::WIDTH);
        let details = (self.details_open && details_fit && !panel_only).then(|| {
            let details = Details {
                folder: self.shown.folder.clone(),
                extra_folders: self.shown.setup.extra_folders.clone(),
                branch: self.facts.branch.clone(),
                uncommitted: self.facts.uncommitted,
                instructions: self.facts.instructions.clone(),
                memory: self.facts.memory.clone(),
                files: changed_files(&self.shown.entries),
            };
            details::render(details, cx).into_any_element()
        });
        let panel = self.panel.open.then(|| {
            self.panel.render(self.shown.folder.as_ref(), self.facts.branch.as_ref(), cx).into_any_element()
        });
        let in_title = self.panel.open.then(|| (!panel_only).then_some(panel_width));
        let title_bar = self.render_title_bar(sidebar_visible, narrow, in_title, cx);

        let orphan = self.orphan().cloned();
        let home = self.shown.entries.is_empty() && self.shown.loading.is_none() && orphan.is_none();
        let state = ComposerState {
            setup: &self.shown.setup,
            busy: self.shown.busy,
            stopping: self.shown.stopping,
            can_compact: !self.shown.busy && self.shown.id.is_some(),
            started: self.shown.id.is_some(),
            centered: home,
            folder: self.shown.folder.clone(),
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
            let request = self.shown.permissions.front().cloned().map(|request| {
                request::render(&request, self.shown.permissions.len() - 1, &self.shown.answers, cx)
            });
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
