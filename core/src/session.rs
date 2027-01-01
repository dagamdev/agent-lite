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
    protocol::{self, Event},
    usage::Usage,
};

const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Tiempo máximo para consultar el uso; lo normal es que tarde uno o dos segundos.
const USAGE_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Session {
    child: Child,
    /// Al soltarlo se cierra la entrada de Claude Code.
    outgoing: Option<mpsc::Sender<Value>>,
    next_request: u64,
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
    let mut command = Command::new(claude);
    command
        .args(["--print", "--verbose"])
        .args(["--input-format", "stream-json", "--output-format", "stream-json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(command)
}

/// Consulta el uso del plan con un proceso breve, para cuando no hay ningún chat en marcha.
/// Bloquea hasta tener la respuesta: hay que llamarla fuera del hilo de la interfaz.
pub fn fetch_usage() -> Option<Usage> {
    let mut command = claude_command().ok()?;
    command
        // No deja un chat vacío en el historial ni arranca servidores MCP o hooks.
        .args(["--no-session-persistence", "--strict-mcp-config"])
        .args(["--settings", r#"{"disableAllHooks":true}"#])
        .stderr(Stdio::null());
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().ok()?;
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let (answer, incoming) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            for event in protocol::parse_line(&line) {
                if let Event::Usage(usage) = event {
                    let _ = answer.send(usage);
                }
            }
        }
    });
    let sent = writeln!(stdin, "{}", protocol::usage_request(0)).and_then(|()| stdin.flush());
    let usage = sent.ok().and_then(|()| incoming.recv_timeout(USAGE_TIMEOUT).ok()).flatten();
    drop(stdin);
    wait_or_kill(&mut child);
    usage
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
    pub fn start(
        folder: &Path,
        model: Option<&str>,
        resume: Option<&Resume>,
    ) -> Result<(Self, Receiver<Event>), String> {
        let mut command = claude_command()?;
        command
            .arg("--include-partial-messages")
            .args(["--permission-prompt-tool", "stdio"])
            // Siempre en modo manual, aunque la configuración global use otro.
            .args(["--permission-mode", "default"])
            // Esta herramienta necesita una interfaz de preguntas que aún no existe.
            .args(["--disallowedTools", "AskUserQuestion"])
            .current_dir(folder)
            .stderr(Stdio::piped());
        if let Some(model) = model {
            command.args(["--model", model]);
        }
        if let Some(resume) = resume {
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

    /// La respuesta llega como [`Event::Usage`].
    pub fn request_usage(&mut self) {
        self.next_request += 1;
        self.send(protocol::usage_request(self.next_request));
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

#[cfg(test)]
mod tests {
    /// Necesita Claude Code con la sesión iniciada: `cargo test -p agent-lite-core -- --ignored`.
    #[test]
    #[ignore = "usa la cuenta real"]
    fn fetches_the_usage_of_the_account() {
        let start = std::time::Instant::now();
        let usage = super::fetch_usage().expect("sin datos de uso");
        println!("{usage:?} en {:?}", start.elapsed());
        for limit in [usage.five_hour, usage.week].into_iter().flatten() {
            println!("{} % hasta {:?}", limit.percent, limit.reset_label());
        }
    }

    /// Sin enviar ningún mensaje al modelo, así que no gasta límite.
    #[test]
    #[ignore = "usa la cuenta real"]
    fn a_running_session_answers_with_the_usage() {
        let (mut session, incoming) = super::Session::start(&std::env::temp_dir(), None, None).unwrap();
        session.request_usage();
        let usage = smol::block_on(async {
            loop {
                match incoming.recv().await.expect("la sesión se ha cerrado") {
                    super::Event::Usage(usage) => break usage,
                    super::Event::Exited { detail } => panic!("la sesión se ha cerrado: {detail}"),
                    _ => {}
                }
            }
        });
        assert!(usage.is_some());
    }
}
