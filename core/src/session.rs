//! Proceso de Claude Code: arranque, lectura y escritura fuera del hilo de la interfaz.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;
use smol::channel::{self, Receiver};

use crate::{
    app_tools, process,
    protocol::{self, Event, Query},
};

const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Tiempo máximo de una consulta suelta; lo normal es que tarde uno o dos segundos.
const QUERY_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Session {
    child: Child,
    /// Al soltarlo se cierra la entrada de Claude Code.
    outgoing: Option<mpsc::Sender<Value>>,
    next_request: u64,
}

/// Cómo arrancar Claude Code. Lo que falta lo decide su propia configuración.
#[derive(Default)]
pub struct Options {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Modo de permisos; sin indicar, el manual.
    pub mode: Option<String>,
    /// Otras carpetas a las que Claude puede acceder.
    pub extra_folders: Vec<PathBuf>,
    pub resume: Option<Resume>,
}

/// Chat anterior con el que se continúa.
pub struct Resume {
    pub id: String,
    /// Sigue en una copia y deja intacto el original.
    pub fork: bool,
}

/// Busca `claude` en el PATH y, si no está, donde lo deja el instalador oficial.
fn find_claude() -> Option<PathBuf> {
    let name = if cfg!(windows) { "claude.exe" } else { "claude" };
    let in_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|dir| dir.join(name)).collect::<Vec<_>>())
        .unwrap_or_default();
    let installed = std::env::home_dir().map(|home| home.join(".local").join("bin").join(name));
    in_path.into_iter().chain(installed).find(|path| path.is_file())
}

/// `claude` listo para hablar por líneas de JSON y sin abrir una consola.
fn claude_command() -> Result<Command, String> {
    let claude = find_claude().ok_or("No encuentro «claude». Instala Claude Code y vuelve a intentarlo.")?;
    let mut command = process::hidden(claude);
    command
        .args(["--print", "--verbose"])
        .args(["--input-format", "stream-json", "--output-format", "stream-json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    Ok(command)
}

/// Chat guardado sobre el que se consulta.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedChat {
    pub folder: PathBuf,
    pub id: String,
}

/// Hace consultas con un proceso breve, para cuando no hay ningún chat en marcha. Con `chat`, las
/// contesta como si se hubiera reanudado, pero sin escribir en su registro.
/// Bloquea hasta tener las respuestas: hay que llamarla fuera del hilo de la interfaz.
pub fn fetch(queries: &[Query], chat: Option<&SavedChat>) -> Vec<Event> {
    try_fetch(queries, chat).unwrap_or_default()
}

fn try_fetch(queries: &[Query], chat: Option<&SavedChat>) -> Option<Vec<Event>> {
    let mut command = claude_command().ok()?;
    command
        // No deja un chat vacío en el historial ni arranca servidores MCP o hooks.
        .args(["--no-session-persistence", "--strict-mcp-config"])
        .args(["--settings", r#"{"disableAllHooks":true}"#])
        .stderr(Stdio::null());
    if let Some(chat) = chat {
        command.args(["--resume", &chat.id]).current_dir(&chat.folder);
    } else if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().ok()?;
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let (answer, incoming) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            for event in protocol::parse_line(&line) {
                let _ = answer.send(event);
            }
        }
    });
    let mut events = Vec::new();
    // De una en una: cada consulta da un solo evento, y así se sabe cuándo han llegado todas.
    for query in queries {
        if writeln!(stdin, "{}", protocol::query(0, query)).and_then(|()| stdin.flush()).is_err() {
            break;
        }
        match incoming.recv_timeout(QUERY_TIMEOUT) {
            Ok(event) => events.push(event),
            Err(_) => break,
        }
    }
    drop(stdin);
    wait_or_kill(&mut child);
    Some(events)
}

/// Espera a que el proceso salga por su cuenta y, si no lo hace, lo cierra.
fn wait_or_kill(child: &mut Child) {
    let start = Instant::now();
    while start.elapsed() < CLOSE_TIMEOUT {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Session {
    pub fn start(folder: &Path, options: &Options) -> Result<(Self, Receiver<Event>), String> {
        let mut command = claude_command()?;
        command
            .arg("--include-partial-messages")
            .args(["--permission-prompt-tool", "stdio"])
            // No pide permiso para mover el chat porque la ventana lo pregunta siempre, en cualquier modo.
            .arg(format!("--allowedTools={}", app_tools::allowed()))
            // Manual salvo que se elija otro en la ventana, aunque la configuración global diga otra cosa.
            .args(["--permission-mode", options.mode.as_deref().unwrap_or("default")])
            .current_dir(folder)
            .stderr(Stdio::piped());
        if let Some(model) = &options.model {
            command.args(["--model", model]);
        }
        if let Some(effort) = &options.effort {
            command.args(["--effort", effort]);
        }
        for folder in &options.extra_folders {
            command.arg("--add-dir").arg(folder);
        }
        if let Some(resume) = &options.resume {
            command.args(["--resume", &resume.id]);
            if resume.fork {
                command.arg("--fork-session");
            }
        }

        let mut child = command.spawn().map_err(|error| format!("No pude abrir Claude Code: {error}"))?;
        let mut stdin = child.stdin.take().ok_or("Claude Code no tiene entrada")?;
        let stdout = child.stdout.take().ok_or("Claude Code no tiene salida")?;
        let mut stderr = child.stderr.take().ok_or("Claude Code no tiene salida de errores")?;

        let (outgoing, to_write) = mpsc::channel::<Value>();
        thread::spawn(move || {
            for message in to_write {
                if writeln!(stdin, "{message}").and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
            // Al terminar se cierra stdin y Claude Code sale por su cuenta.
        });

        let errors = thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).trim().to_string()
        });

        let (events, incoming) = channel::unbounded();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                for event in protocol::parse_line(&line) {
                    if events.send_blocking(event).is_err() {
                        return;
                    }
                }
            }
            let detail = errors.join().unwrap_or_default();
            let _ = events.send_blocking(Event::Exited { detail });
        });

        Ok((Self { child, outgoing: Some(outgoing), next_request: 0 }, incoming))
    }

    pub fn send(&self, message: Value) -> bool {
        self.outgoing.as_ref().is_some_and(|outgoing| outgoing.send(message).is_ok())
    }

    pub fn interrupt(&mut self) {
        self.next_request += 1;
        self.send(protocol::interrupt(&format!("interrupt-{}", self.next_request)));
    }

    /// La respuesta llega como un evento más.
    pub fn ask(&mut self, query: &Query) {
        self.next_request += 1;
        self.send(protocol::query(self.next_request, query));
    }
}

impl Drop for Session {
    /// Deja que Claude Code termine por su cuenta para que guarde el chat y lo marque como cerrado.
    /// Puede tardar hasta `CLOSE_TIMEOUT`: conviene soltar la sesión fuera del hilo de la interfaz.
    fn drop(&mut self) {
        // Sin interrumpir, acabaría la respuesta en curso antes de salir.
        self.interrupt();
        self.outgoing = None;
        wait_or_kill(&mut self.child);
    }
}

/// Cierra varias a la vez, para no esperar a una detrás de otra. Bloquea hasta que terminan todas.
pub fn close_all(sessions: Vec<Session>) {
    thread::scope(|scope| {
        for session in sessions {
            scope.spawn(move || drop(session));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_tools::Action;

    /// Necesita Claude Code con la sesión iniciada: `cargo test -p claulite-core -- --ignored`.
    #[test]
    #[ignore = "usa la cuenta real"]
    fn fetches_everything_without_a_chat() {
        let events = fetch(&[Query::Info, Query::Applied, Query::Usage], None);
        let [Event::Info(info), Event::Applied(applied), Event::Usage(Some(usage))] = events.as_slice()
        else {
            panic!("respuestas inesperadas: {events:?}");
        };
        assert!(!info.models.is_empty() && !info.commands.is_empty());
        assert!(!applied.model.is_empty());
        assert!(usage.five_hour.is_some() || usage.week.is_some());
    }

    /// Sin enviar ningún mensaje al modelo, así que no gasta límite.
    #[test]
    #[ignore = "usa la cuenta real"]
    fn a_running_session_changes_mode_and_effort() {
        let (mut session, incoming) = Session::start(&std::env::temp_dir(), &Options::default()).unwrap();
        let changes = [Query::Start, Query::SetEffort("low".into()), Query::SetMode("plan".into())];
        for query in changes.iter().chain(&[Query::Applied, Query::Context]) {
            session.ask(query);
        }
        let (mut mode, mut effort, mut context, mut tools_listed) = (None, None, None, false);
        let answers = async {
            // Las herramientas se piden en paralelo a las consultas.
            while context.is_none() || !tools_listed {
                match incoming.recv().await.expect("la sesión se ha cerrado") {
                    Event::Mode(name) => mode = Some(name),
                    Event::Applied(applied) => effort = applied.effort,
                    Event::AppTool { request_id, message } => {
                        tools_listed |= message["method"] == "tools/list";
                        if let Action::Reply(reply) = app_tools::receive(&request_id, &message, None, false) {
                            session.send(reply);
                        }
                    }
                    Event::Context(usage) => context = usage,
                    Event::Exited { detail } => panic!("la sesión se ha cerrado: {detail}"),
                    _ => {}
                }
            }
        };
        smol::block_on(smol::future::or(answers, async {
            smol::Timer::after(QUERY_TIMEOUT).await;
        }));
        assert_eq!((mode.as_deref(), effort.as_deref()), (Some("plan"), Some("low")));
        assert!(tools_listed, "Claude Code no ha pedido las herramientas de la aplicación");
        assert!(context.is_some_and(|context| context.limit > 0));
    }
}
