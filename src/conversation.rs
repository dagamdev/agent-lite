//! Un chat: su proceso de Claude Code, la conversación y lo que está pendiente en ella.
//!
//! La ventana muestra uno, pero puede haber otros trabajando a la vez. Lo que va aquí es de cada uno; lo que es de la
//! ventana está en `chat`.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use claulite_core::{
    activity::{self, FileChange, ToolState},
    app_tools,
    history::HistoryEntry,
    plan::{self, Plan},
    protocol::{self, Event, PermissionRequest, Query, Stage},
    session::Session,
    time::Timestamp,
};
use gpui_kit::*;

use crate::{
    composer::{Draft, Setup},
    request::Answers,
    transcript::{self, Activity, Entry},
};

/// Entradas que se cargan de un chat anterior: Claude conserva el resto, pero mostrarlas gastaría RAM.
pub const HISTORY_LIMIT: usize = 400;
/// Mientras Claude trabaja, el contexto se consulta como mucho cada este tiempo.
const CONTEXT_AGE: Duration = Duration::from_secs(8);

/// Lo que la lista de chats indica de uno que no está en reposo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Working,
    /// Claude no sigue hasta que se le conteste.
    Waiting,
    /// Ha acabado y aún no se ha visto.
    Finished,
}

pub struct Conversation {
    /// Lo distingue de los demás mientras la ventana está abierta. Un chat nuevo tarda en tener `id`.
    pub key: u64,
    /// Identificador de Claude Code, si ya está guardado.
    pub id: Option<String>,
    pub folder: Option<PathBuf>,
    pub setup: Setup,
    /// Mensaje a medio escribir, mientras se ve otro chat.
    pub draft: Draft,
    pub session: Option<Session>,
    pub events: Option<Task<()>>,
    /// El proceso se está cerrando, o el chat se está moviendo: aún no se le puede enviar nada.
    pub restarting: bool,
    /// Lectura en curso del chat guardado.
    pub loading: Option<Task<()>>,
    /// Cálculo del contexto de un chat guardado.
    pub context_task: Option<Task<()>>,
    context_asked: Instant,
    pub entries: Vec<Entry>,
    /// Entrada en la que empezó la respuesta actual.
    turn_start: usize,
    pub list: ListState,
    /// Puede haber varios a la vez si Claude lanza herramientas en paralelo.
    pub permissions: VecDeque<PermissionRequest>,
    pub answers: Answers,
    /// Carpeta a la que se ha aceptado mover el chat cuando acabe la respuesta.
    pub moving_to: Option<PathBuf>,
    /// Momento en que apareció el permiso que se está mostrando.
    pub shown_since: Instant,
    pub busy: bool,
    pub stopping: bool,
    /// Acabó mientras se veía otro chat.
    pub unseen: bool,
    /// Pasos del encargo en curso.
    pub plan: Option<Plan>,
    stage: Stage,
    pub working_since: Instant,
}

impl Conversation {
    pub fn new(key: u64, folder: Option<PathBuf>, setup: Setup) -> Self {
        // La última fila no es una entrada: la dibuja `render_tail`.
        let list = ListState::new(1, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let now = Instant::now();
        Self {
            key,
            id: None,
            folder,
            setup,
            draft: Draft::default(),
            session: None,
            events: None,
            restarting: false,
            loading: None,
            context_task: None,
            context_asked: now,
            entries: Vec::new(),
            turn_start: 0,
            list,
            permissions: VecDeque::new(),
            answers: Answers::new(),
            moving_to: None,
            shown_since: now,
            busy: false,
            stopping: false,
            unseen: false,
            plan: None,
            stage: Stage::Thinking,
            working_since: now,
        }
    }

    pub fn mark(&self) -> Option<Mark> {
        match self.busy {
            true if self.permissions.is_empty() || self.stopping => Some(Mark::Working),
            true => Some(Mark::Waiting),
            false => self.unseen.then_some(Mark::Finished),
        }
    }

    /// Hay algo en marcha que se perdería al olvidar el chat.
    pub fn is_active(&self) -> bool {
        self.busy || self.restarting
    }

    /// Las imágenes descodificadas se quedarían en memoria.
    pub fn free_pictures(&mut self, cx: &mut App) {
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
    }

    /// Le pregunta el contexto a su proceso. Devuelve si lo hay.
    pub fn ask_context(&mut self) -> bool {
        self.context_asked = Instant::now();
        if let Some(session) = &mut self.session {
            session.ask(&Query::Context);
        }
        self.session.is_some()
    }

    /// Añade el mensaje que se acaba de enviar y queda a la espera de la respuesta.
    pub fn start_turn(&mut self, text: SharedString, pictures: Vec<Arc<Image>>) {
        self.turn_start = self.entries.len();
        self.push(Entry::User { text, pictures, at: Some(Timestamp::now()) });
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        self.busy = true;
        self.stopping = false;
        self.stage = Stage::Thinking;
        self.working_since = Instant::now();
        self.remeasure_tail();
    }

    fn stop_working(&mut self) {
        self.busy = false;
        self.stopping = false;
    }

    pub fn show_history(&mut self, entries: Vec<HistoryEntry>, truncated: bool) {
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

    pub fn push(&mut self, entry: Entry) {
        self.insert(self.entries.len(), entry);
    }

    fn insert(&mut self, index: usize, entry: Entry) {
        self.entries.insert(index, entry);
        self.list.splice(index..index, 1);
        // Una tanda en curso vuelve a su sitio cuando deja de ser lo último.
        if index > 0 {
            self.remeasure(index - 1);
        }
    }

    fn remeasure(&self, index: usize) {
        self.list.remeasure_items(index..index + 1);
    }

    pub fn remeasure_tail(&self) {
        self.remeasure(self.entries.len());
    }

    /// La tanda de herramientas en curso. Se dibuja al final, debajo de los pasos, y no en su sitio.
    pub fn live_activity(&self) -> Option<(usize, &Activity)> {
        match self.entries.last() {
            Some(Entry::Activity(activity)) if self.busy => Some((self.entries.len() - 1, activity)),
            _ => None,
        }
    }

    /// Lo que hace Claude en este momento, en pocas palabras.
    pub fn doing(&self) -> String {
        if self.stopping {
            return "Deteniendo".into();
        }
        if !self.permissions.is_empty() {
            return "Esperando tu respuesta".into();
        }
        let calls = self.live_activity().map(|(_, activity)| activity.calls.as_slice()).unwrap_or_default();
        let mut running = calls.iter().filter(|call| call.state == ToolState::Running);
        if let Some(call) = running.next() {
            return match running.count() {
                0 => call.doing(),
                more => format!("{} (y {more} más)", call.doing()),
            };
        }
        match &self.stage {
            Stage::Thinking => "Pensando".into(),
            Stage::Writing => "Escribiendo".into(),
            Stage::Preparing(tool) => activity::preparing(tool).into(),
        }
    }

    /// Las herramientas seguidas se agrupan en una sola entrada.
    fn push_call(&mut self, call: activity::ToolCall) {
        if plan::is_update(&call.name) {
            plan::apply(&mut self.plan, &call.input);
            return;
        }
        if !matches!(self.entries.last(), Some(Entry::Activity(_))) {
            self.push(Entry::Activity(Activity::default()));
        }
        if let Some(Entry::Activity(activity)) = self.entries.last_mut() {
            activity.push(call);
        }
        self.remeasure(self.entries.len() - 1);
    }

    /// Deja los pasos del encargo en la conversación, antes de la respuesta final.
    fn close_plan(&mut self, completed: bool) {
        let Some(mut plan) = self.plan.take() else { return };
        if completed {
            plan.finish();
        }
        let end = self.entries.len();
        let answered = matches!(self.entries.last(), Some(Entry::Assistant(_)));
        self.insert(if answered { end - 1 } else { end }, Entry::Plan { plan, open: false });
    }

    /// Cierra una respuesta: pasos, archivos modificados, hora y botón para copiarla.
    fn finish_turn(&mut self, at: Option<Timestamp>) {
        // Una respuesta detenida o con error acaba en un aviso.
        self.close_plan(matches!(self.entries.last(), Some(Entry::Assistant(_))));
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

    pub fn notice(&mut self, text: impl Into<SharedString>, is_error: bool) {
        self.push(Entry::Notice { text: text.into(), is_error });
    }

    pub fn toggle_activity(&mut self, index: usize, call: Option<usize>) {
        if let Some(Entry::Activity(activity)) = self.entries.get_mut(index) {
            activity.toggle(call);
            // Lo que se abre debe quedarse donde se ha pulsado, no saltar al final.
            self.list.pause_following_tail();
            self.remeasure(index);
            self.remeasure_tail();
        }
    }

    pub fn toggle_plan(&mut self, index: usize) {
        if let Some(Entry::Plan { open, .. }) = self.entries.get_mut(index) {
            *open = !*open;
            self.list.pause_following_tail();
            self.remeasure(index);
        }
    }

    pub fn show_all_files(&mut self, index: usize) {
        if let Some(Entry::Changes { open, .. }) = self.entries.get_mut(index) {
            *open = true;
            self.list.pause_following_tail();
            self.remeasure(index);
        }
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

    /// Aplica a este chat lo que dice Claude Code. Lo que depende de la ventana lo hace `Chat::handle`.
    pub fn handle(&mut self, event: Event) {
        match event {
            Event::Ready { model, session_id, mode } => {
                self.setup.applied.model = model;
                if !mode.is_empty() {
                    self.setup.mode = mode;
                }
                self.id = Some(session_id);
            }
            Event::Mode(mode) => self.setup.mode = mode,
            Event::Info(info) => self.setup.info = Arc::new(info),
            Event::Applied(applied) => self.setup.applied = applied,
            Event::Context(context) => self.setup.context = context.or(self.setup.context.take()),
            Event::ChangeRejected(error) => {
                self.notice(format!("Claude Code no ha aceptado el cambio: {error}"), true);
            }
            // Es de la cuenta, no de un chat.
            Event::Usage(_) => {}
            Event::Stage(stage) => self.stage = stage,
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
                self.stage = Stage::Thinking;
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
                    self.ask_context();
                }
            }
            Event::Permission(request) => self.ask_permission(request),
            Event::PermissionCancelled { request_id } => {
                self.withdraw_permission(|request| request.request_id == request_id);
            }
            Event::AppTool { request_id, message } => {
                match app_tools::receive(&request_id, &message, self.folder.as_deref(), self.plan.is_some()) {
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
                self.stop_working();
            }
            Event::Exited { detail } => {
                self.close_plan(false);
                self.permissions.clear();
                self.answers.clear();
                self.stop_working();
                let text = if detail.is_empty() {
                    "Claude Code se ha cerrado. El próximo mensaje lo volverá a abrir.".to_string()
                } else {
                    format!("Claude Code se ha cerrado: {detail}")
                };
                self.notice(text, true);
            }
        }
        // Al acabar, la última tanda de herramientas vuelve de la fila final a su sitio.
        if let Some(last) = self.entries.len().checked_sub(1) {
            self.remeasure(last);
        }
        self.remeasure_tail();
    }
}

/// Archivos modificados en una parte de la conversación.
pub fn changed_files(entries: &[Entry]) -> Vec<FileChange> {
    let calls = entries.iter().filter_map(|entry| match entry {
        Entry::Activity(activity) => Some(&activity.calls),
        _ => None,
    });
    activity::changes(calls.flatten())
}
