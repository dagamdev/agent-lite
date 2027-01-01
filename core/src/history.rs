//! Chats anteriores, leídos de los registros que Claude Code guarda en `~/.claude/projects`.
//!
//! El formato es interno de Claude Code y puede cambiar: lo que no se reconoce se omite.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde_json::{Value, json};

use crate::{
    activity::{self, Picture, ToolCall, ToolState},
    time::Timestamp,
};

/// Algunos registros pasan de 50 MB. Los datos de la lista se repiten a lo largo del archivo, así
/// que basta con leer el principio y el final.
const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: [u64; 2] = [256 * 1024, 4 * 1024 * 1024];
const TITLE_CHARS: usize = 80;
/// Título de un mensaje que solo trae imágenes.
const ONLY_PICTURES: &str = "[imagen]";
/// Nombre más largo que Claude Code deja entero en `projects`.
const MAX_PROJECT_NAME: usize = 200;
/// Imágenes que se conservan de un chat: descodificadas ocupan varios megas cada una.
const MAX_PICTURES: usize = 24;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub folder: PathBuf,
    pub path: PathBuf,
    pub modified: SystemTime,
    /// Su carpeta se movió o se borró: el chat se puede leer, pero no continuar.
    pub orphan: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HistoryEntry {
    User { text: String, pictures: Vec<Picture>, at: Option<Timestamp> },
    Assistant { text: String, at: Option<Timestamp> },
    Tool(Box<ToolCall>),
}

fn claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".claude")))
}

/// Nombre que da Claude Code a la carpeta donde guarda los chats de un proyecto.
fn project_name(folder: &Path) -> String {
    folder.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Instrucciones (`CLAUDE.md`) y memoria que Claude Code usa en una carpeta, si existen.
pub fn instructions_and_memory(folder: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let instructions = [folder.join("CLAUDE.md"), folder.join(".claude").join("CLAUDE.md")];
    let memory = claude_dir()
        .map(|dir| dir.join("projects").join(project_name(folder)).join("memory").join("MEMORY.md"));
    (instructions.into_iter().find(|path| path.is_file()), memory.filter(|path| path.is_file()))
}

/// Recuerda lo ya leído para no volver a abrir los registros que no han cambiado.
#[derive(Default)]
pub struct Index {
    seen: HashMap<PathBuf, (SystemTime, u64, Option<SessionInfo>)>,
}

impl Index {
    /// Los chats guardados, del más reciente al más antiguo.
    pub fn scan(&mut self) -> Vec<SessionInfo> {
        claude_dir().map(|dir| self.scan_in(&dir.join("projects"))).unwrap_or_default()
    }

    pub fn scan_in(&mut self, projects: &Path) -> Vec<SessionInfo> {
        let mut seen = HashMap::new();
        for project in std::fs::read_dir(projects).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(project.path()).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_none_or(|extension| extension != "jsonl") {
                    continue;
                }
                let Ok(metadata) = file.metadata() else { continue };
                let Ok(modified) = metadata.modified() else { continue };
                let size = metadata.len();
                let info = match self.seen.remove(&path) {
                    Some((date, length, info)) if date == modified && length == size => info,
                    _ => read_info(&path, modified, size),
                };
                seen.insert(path, (modified, size, info));
            }
        }
        self.seen = seen;
        let mut sessions: Vec<_> = self.seen.values().filter_map(|(_, _, info)| info.clone()).collect();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.modified));
        mark_orphans(&mut sessions);
        sessions
    }
}

/// Se comprueba en cada lectura, y no se recuerda, porque la carpeta puede reaparecer sin que cambie el registro.
fn mark_orphans(sessions: &mut [SessionInfo]) {
    let mut known: HashMap<PathBuf, bool> = HashMap::new();
    for session in sessions {
        session.orphan = *known.entry(session.folder.clone()).or_insert_with_key(|folder| !folder.is_dir());
    }
}

/// Borra un chat para siempre: su registro y lo que Claude Code guarda aparte con su identificador.
/// La carpeta en la que trabajaba no se toca.
pub fn delete(session: &SessionInfo) -> Result<(), String> {
    // El otro proceso seguiría escribiendo en él.
    if open_elsewhere().contains(&session.id) {
        return Err("está abierto en otro programa. Ciérralo ahí y vuelve a intentarlo.".into());
    }
    delete_in(claude_dir().as_deref(), session).map_err(|error| error.to_string())
}

fn delete_in(claude: Option<&Path>, session: &SessionInfo) -> std::io::Result<()> {
    std::fs::remove_file(&session.path)?;
    // El nombre sale de un archivo. Uno como `..` llevaría a borrar otra carpeta.
    if !is_session_id(&session.id) {
        return Ok(());
    }
    let related = ["file-history", "session-env"];
    let related = claude.into_iter().flat_map(|dir| related.map(|name| dir.join(name).join(&session.id)));
    // Subagentes y resultados largos de las herramientas.
    for folder in related.chain([session.path.with_extension("")]) {
        // Casi nunca están todas, y sin el registro lo que quede ya no se ve.
        let _ = std::fs::remove_dir_all(folder);
    }
    Ok(())
}

/// Hace que un chat continúe en otra carpeta, igual que la app de Claude: lleva su registro con los demás chats
/// de esa carpeta y lo apunta en él. Los archivos de las dos carpetas no se tocan.
pub fn relocate(session: &SessionInfo, folder: &Path) -> Result<(), String> {
    // El otro proceso seguiría escribiendo en la ruta de antes.
    if open_elsewhere().contains(&session.id) {
        return Err("está abierto en otro programa. Ciérralo ahí y vuelve a intentarlo.".into());
    }
    if !folder.is_dir() {
        return Err(format!("la carpeta {} no existe.", folder.display()));
    }
    relocate_in(session, folder).map_err(|error| error.to_string())
}

fn relocate_in(session: &SessionInfo, folder: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let name = project_name(folder);
    // A partir de aquí Claude Code acorta el nombre a su manera y no encontraría el chat.
    if name.len() > MAX_PROJECT_NAME {
        return Err(Error::new(ErrorKind::InvalidInput, "la ruta de la carpeta es demasiado larga."));
    }
    if !is_session_id(&session.id) {
        return Err(Error::new(ErrorKind::InvalidInput, "no se reconoce su identificador."));
    }
    let projects = session.path.parent().and_then(Path::parent).ok_or(ErrorKind::NotFound)?;
    let target = projects.join(name);
    std::fs::create_dir_all(&target)?;
    let path = target.join(format!("{}.jsonl", session.id));
    // Subagentes y resultados largos de las herramientas.
    let (extras, new_extras) = (session.path.with_extension(""), path.with_extension(""));
    let moves = path != session.path;
    if moves && (path.exists() || new_extras.exists()) {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            "ya hay un chat con su identificador en esa carpeta.",
        ));
    }
    let has_extras = moves && extras.is_dir();
    if has_extras {
        std::fs::rename(&extras, &new_extras)?;
    }
    // Si algo falla se deja todo como estaba: el chat no puede quedar repartido entre dos sitios.
    let undo_extras = |error| {
        if has_extras {
            let _ = std::fs::rename(&new_extras, &extras);
        }
        error
    };
    if moves {
        std::fs::rename(&session.path, &path).map_err(undo_extras)?;
    }
    write_relocation(&path, session, folder).map_err(|error| {
        if moves {
            let _ = std::fs::rename(&path, &session.path);
        }
        undo_extras(error)
    })
}

fn write_relocation(path: &Path, session: &SessionInfo, folder: &Path) -> std::io::Result<()> {
    let mut file = OpenOptions::new().read(true).append(true).open(path)?;
    let record = json!({ "type": "relocated", "sessionId": session.id, "relocatedCwd": folder });
    // Si la última línea quedó a medias, el registro iría pegado a ella y no se leería.
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    let separator = if last == *b"\n" { "" } else { "\n" };
    file.write_all(format!("{separator}{record}\n").as_bytes())?;
    // Moverlo no es usarlo: conserva su sitio en la lista.
    file.set_modified(session.modified)
}

/// Claude Code usa identificadores UUID.
fn is_session_id(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn read_range(path: &Path, start: u64, length: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(length).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Valor del último registro de un tipo. La primera línea puede estar cortada y no se interpreta.
fn last_value(text: &str, kind: &str, key: &str) -> Option<String> {
    text.lines().rev().filter(|line| line.contains(kind)).find_map(|line| {
        let message: Value = serde_json::from_str(line).ok()?;
        (message["type"] == kind).then(|| message[key].as_str().map(str::to_string))?
    })
}

fn read_info(path: &Path, modified: SystemTime, size: u64) -> Option<SessionInfo> {
    let id = path.file_stem()?.to_str()?.to_string();
    let head = read_range(path, 0, HEAD_BYTES)?;
    let (mut title, mut relocated) = (None, None);
    for length in TAIL_BYTES {
        let tail = read_range(path, size.saturating_sub(length), length)?;
        title = last_value(&tail, "custom-title", "customTitle");
        relocated = last_value(&tail, "relocated", "relocatedCwd");
        if title.is_some() || length >= size {
            break;
        }
    }

    let (mut first_folder, mut first_prompt) = (None, None);
    for line in head.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else { continue };
        if first_folder.is_none() {
            first_folder = message["cwd"].as_str().map(PathBuf::from);
        }
        if first_prompt.is_none() {
            first_prompt = user_text(&message);
        }
        if first_folder.is_some() && first_prompt.is_some() {
            break;
        }
    }
    // Sin título ni mensajes no hay nada que reanudar.
    let title = title.filter(|title| !title.trim().is_empty()).or(first_prompt)?;
    let line = title.lines().find(|line| !line.trim().is_empty())?.trim();
    Some(SessionInfo {
        id,
        title: line.chars().take(TITLE_CHARS).collect(),
        // Un chat puede moverse de carpeta; `cwd` cambia además con cada `cd` y no sirve por sí solo.
        folder: relocated.map(PathBuf::from).or(first_folder)?,
        path: path.to_path_buf(),
        modified,
        orphan: false,
    })
}

/// Texto que escribió la persona, o nada si el registro lo generó la propia herramienta.
fn user_text(message: &Value) -> Option<String> {
    if message["type"] != "user"
        || message["isMeta"] == true
        || message["isSidechain"] == true
        || message["isCompactSummary"] == true
        || message["promptSource"] == "system"
    {
        return None;
    }
    let content = &message["message"]["content"];
    let mut text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    remove_sections(&mut text, "<system-reminder>", "</system-reminder>");
    // Claude Code apunta así de qué archivo salió cada imagen.
    remove_sections(&mut text, "[Image: source:", "]");
    let has_image =
        content.as_array().is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "image"));
    let text = text.trim();
    let internal = ["<local-command", "<command-name>", "<task-notification", "<artifact-"];
    if internal.iter().any(|tag| text.starts_with(tag)) {
        return None;
    }
    match (text.is_empty(), has_image) {
        (false, _) => Some(text.to_string()),
        (true, true) => Some(ONLY_PICTURES.to_string()),
        (true, false) => None,
    }
}

fn remove_sections(text: &mut String, open: &str, close: &str) {
    while let Some(start) = text.find(open) {
        let Some(length) = text[start..].find(close) else { break };
        text.replace_range(start..start + length + close.len(), "");
    }
}

/// Últimas `limit` entradas de un chat. Indica también si se han dejado fuera otras anteriores.
pub fn load(path: &Path, limit: usize) -> std::io::Result<(Vec<HistoryEntry>, bool)> {
    let mut reader = BufReader::with_capacity(1 << 16, File::open(path)?);
    let mut entries: VecDeque<HistoryEntry> = VecDeque::new();
    let mut truncated = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let Ok(text) = std::str::from_utf8(&line) else { continue };
        // Descarta sin interpretar la mayor parte del archivo: son registros internos.
        if !text.contains(r#""type":"user""#) && !text.contains(r#""type":"assistant""#) {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(text) else { continue };
        if message["isSidechain"] == true {
            continue;
        }
        let at = message["timestamp"].as_str().and_then(|time| time.parse().ok());
        let content = &message["message"]["content"];
        if message["type"] == "user" {
            for result in activity::results(&message) {
                let call = entries.iter_mut().rev().find_map(|entry| match entry {
                    HistoryEntry::Tool(call) if call.id == result.id => Some(call),
                    _ => None,
                });
                if let Some(call) = call {
                    call.finish(result);
                }
            }
            let is_result = content
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"));
            if !is_result && let Some(text) = user_text(&message) {
                let text = if text == ONLY_PICTURES { String::new() } else { text };
                entries.push_back(HistoryEntry::User { text, pictures: activity::pictures(content), at });
            }
        } else if message["type"] == "assistant" {
            for block in content.as_array().into_iter().flatten() {
                if block["type"] == "text" {
                    let text = block["text"].as_str().unwrap_or_default().trim();
                    if !text.is_empty() {
                        entries.push_back(HistoryEntry::Assistant { text: text.to_string(), at });
                    }
                } else if block["type"] == "tool_use" {
                    entries.push_back(HistoryEntry::Tool(Box::new(ToolCall::new(
                        block["id"].as_str().unwrap_or_default().to_string(),
                        block["name"].as_str().unwrap_or_default().to_string(),
                        block["input"].clone(),
                    ))));
                }
            }
        }
        while entries.len() > limit {
            entries.pop_front();
            truncated = true;
        }
    }
    let mut room = MAX_PICTURES;
    for entry in entries.iter_mut().rev() {
        let pictures = match entry {
            HistoryEntry::User { pictures, .. } => pictures,
            HistoryEntry::Tool(call) => {
                // Lo que quedó a medias no sigue en marcha.
                if call.state == ToolState::Running {
                    call.state = ToolState::Done;
                }
                &mut call.pictures
            }
            HistoryEntry::Assistant { .. } => continue,
        };
        pictures.truncate(room);
        room -= pictures.len();
    }
    Ok((entries.into(), truncated))
}

/// Chats que otro proceso de Claude Code tiene abiertos ahora.
///
/// Si uno terminó mal queda apuntado, así que se comprueba que su proceso siga vivo.
pub fn open_elsewhere() -> HashSet<String> {
    let Some(dir) = claude_dir() else { return HashSet::new() };
    std::fs::read_dir(dir.join("sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|extension| extension == "json"))
        .filter_map(|file| std::fs::read_to_string(file.path()).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|session| session["pid"].as_u64().is_some_and(|pid| is_running(pid as u32)))
        .filter_map(|session| session["sessionId"].as_str().map(str::to_string))
        .collect()
}

#[cfg(windows)]
fn is_running(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    // SAFETY: el identificador se comprueba antes de usarlo y se cierra una sola vez.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0;
        let read = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        read && code == STILL_ACTIVE
    }
}

/// Ante la duda se considera abierto: lo peor que pasa es seguir en una copia.
#[cfg(not(windows))]
fn is_running(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Carpeta temporal que se borra al terminar la prueba.
    struct TempProjects(PathBuf);

    impl TempProjects {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("agent-lite-{name}-{}", std::process::id()));
            std::fs::create_dir_all(root.join("project")).unwrap();
            Self(root)
        }

        fn write(&self, id: &str, lines: &[&str]) -> PathBuf {
            let path = self.0.join("project").join(format!("{id}.jsonl"));
            std::fs::write(&path, lines.join("\n") + "\n").unwrap();
            path
        }
    }

    impl Drop for TempProjects {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn uses_the_last_title_and_the_relocated_folder() {
        let projects = TempProjects::new("title");
        projects.write(
            "s1",
            &[
                r#"{"type":"user","cwd":"/old","message":{"content":"hola"}}"#,
                r#"{"type":"custom-title","customTitle":"Primero"}"#,
                r#"{"type":"relocated","relocatedCwd":"/new"}"#,
                r#"{"type":"custom-title","customTitle":"Definitivo"}"#,
                r#"{"type":"user","cwd":"/new/sub","message":{"content":"adiós"}}"#,
            ],
        );
        let sessions = Index::default().scan_in(&projects.0);
        assert_eq!(sessions.len(), 1);
        assert_eq!((sessions[0].id.as_str(), sessions[0].title.as_str()), ("s1", "Definitivo"));
        assert_eq!(sessions[0].folder, PathBuf::from("/new"));
    }

    #[test]
    fn falls_back_to_the_first_prompt_and_skips_empty_chats() {
        let projects = TempProjects::new("prompt");
        projects.write(
            "s1",
            &[
                r#"{"type":"user","cwd":"/a","isMeta":true,"message":{"content":"interno"}}"#,
                r#"{"type":"user","cwd":"/a","message":{"content":"<system-reminder>x</system-reminder>\n¿Qué tal?\nmás"}}"#,
            ],
        );
        projects.write("s2", &[r#"{"type":"mode","mode":"default"}"#]);
        let sessions = Index::default().scan_in(&projects.0);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "¿Qué tal?");
    }

    #[test]
    fn marks_chats_while_their_folder_is_missing() {
        let projects = TempProjects::new("folders");
        let folder = projects.0.join("work");
        let line = serde_json::json!({ "type": "user", "cwd": folder, "message": { "content": "a" } });
        projects.write("s1", &[&line.to_string()]);
        let mut index = Index::default();
        assert!(index.scan_in(&projects.0)[0].orphan);
        // El registro no cambia, pero la carpeta reaparece.
        std::fs::create_dir(&folder).unwrap();
        assert!(!index.scan_in(&projects.0)[0].orphan);
    }

    #[test]
    fn deletes_a_chat_and_nothing_else() {
        let projects = TempProjects::new("delete");
        let line = r#"{"type":"user","cwd":"/a","message":{"content":"uno"}}"#;
        let (id, other) = ("00000000-0000-0000-0000-00000000000a", "00000000-0000-0000-0000-00000000000b");
        for id in [id, other] {
            projects.write(id, &[line]);
            std::fs::create_dir_all(projects.0.join("project").join(id).join("subagents")).unwrap();
            std::fs::create_dir_all(projects.0.join("file-history").join(id)).unwrap();
        }
        let mut index = Index::default();
        let session = index.scan_in(&projects.0).into_iter().find(|session| session.id == id).unwrap();
        delete_in(Some(&projects.0), &session).unwrap();
        assert_eq!(index.scan_in(&projects.0).len(), 1);
        for (id, exists) in [(id, false), (other, true)] {
            assert_eq!(projects.0.join("project").join(id).exists(), exists);
            assert_eq!(projects.0.join("file-history").join(id).exists(), exists);
        }
        assert!(delete_in(Some(&projects.0), &session).is_err());
    }

    #[test]
    fn moves_a_chat_to_another_folder() {
        let projects = TempProjects::new("relocate");
        let id = "00000000-0000-0000-0000-00000000000a";
        let (old, new) = (projects.0.join("old"), projects.0.join("new"));
        for folder in [&old, &new] {
            std::fs::create_dir(folder).unwrap();
        }
        let line = json!({ "type": "user", "cwd": old, "message": { "content": "hola" } }).to_string();
        let path = projects.write(id, &[&line]);
        // Una línea a medias, como tras un cierre brusco.
        std::fs::write(&path, format!("{line}\n{{\"type\":")).unwrap();
        std::fs::create_dir_all(path.with_extension("").join("subagents")).unwrap();

        let mut index = Index::default();
        let before = index.scan_in(&projects.0).remove(0);
        relocate_in(&before, &new).unwrap();
        let sessions = index.scan_in(&projects.0);
        assert_eq!(sessions.len(), 1);
        let after = &sessions[0];
        assert_eq!((&after.folder, &after.title, after.modified), (&new, &before.title, before.modified));
        assert_eq!(after.path, projects.0.join(project_name(&new)).join(format!("{id}.jsonl")));
        assert!(after.path.with_extension("").join("subagents").is_dir());
        assert!(!path.exists() && !path.with_extension("").exists());

        // Y se puede volver a mover.
        relocate_in(after, &old).unwrap();
        assert_eq!(index.scan_in(&projects.0)[0].folder, old);
    }

    #[test]
    fn a_failed_move_leaves_the_chat_in_place() {
        let projects = TempProjects::new("relocate-fail");
        let id = "00000000-0000-0000-0000-00000000000a";
        let path = projects.write(id, &[r#"{"type":"user","cwd":"/a","message":{"content":"hola"}}"#]);
        let before = std::fs::read(&path).unwrap();
        let session = Index::default().scan_in(&projects.0).remove(0);
        let folder = projects.0.join("new");
        let taken = projects.0.join(project_name(&folder));
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join(format!("{id}.jsonl")), "otro").unwrap();
        assert!(relocate_in(&session, &folder).is_err());
        assert!(relocate_in(&session, Path::new(&"x".repeat(MAX_PROJECT_NAME + 1))).is_err());
        assert!(relocate_in(&SessionInfo { id: "..".into(), ..session }, &folder).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(taken.join(format!("{id}.jsonl"))).unwrap(), b"otro");
    }

    #[test]
    fn a_strange_name_never_deletes_folders() {
        let projects = TempProjects::new("strange");
        // El identificador de este archivo es `..`.
        let path = projects.write("..", &[]);
        let session = SessionInfo {
            id: "..".into(),
            title: String::new(),
            folder: PathBuf::new(),
            path: path.clone(),
            modified: SystemTime::UNIX_EPOCH,
            orphan: false,
        };
        std::fs::create_dir_all(projects.0.join("file-history")).unwrap();
        delete_in(Some(&projects.0), &session).unwrap();
        assert!(
            !path.exists() && projects.0.join("project").is_dir() && projects.0.join("file-history").is_dir()
        );
    }

    #[test]
    #[cfg(windows)]
    fn tells_running_processes_from_finished_ones() {
        assert!(is_running(std::process::id()));
        let mut child = std::process::Command::new("cmd").args(["/C", "exit"]).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!is_running(pid));
    }

    #[test]
    fn notices_changed_files() {
        let projects = TempProjects::new("cache");
        let first = r#"{"type":"user","cwd":"/a","message":{"content":"uno"}}"#;
        projects.write("s1", &[first]);
        let mut index = Index::default();
        assert_eq!(index.scan_in(&projects.0)[0].title, "uno");
        projects.write("s1", &[first, r#"{"type":"custom-title","customTitle":"Nuevo título"}"#]);
        assert_eq!(index.scan_in(&projects.0)[0].title, "Nuevo título");
    }

    #[test]
    fn loads_the_conversation_without_internal_records() {
        let projects = TempProjects::new("load");
        let path = projects.write(
            "s1",
            &[
                r#"{"type":"user","message":{"content":"crea a.txt"}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Voy."}]}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"a.txt"}}]}}"#,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":true,"content":"no"}]}}"#,
                r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagente"}]}}"#,
                r#"{"type":"user","promptSource":"system","message":{"content":"<task-notification>x"}}"#,
                r#"{"type":"user","message":{"content":"línea cortada"#,
            ],
        );
        let (entries, truncated) = load(&path, 10).unwrap();
        assert!(!truncated);
        let [
            HistoryEntry::User { text, .. },
            HistoryEntry::Assistant { text: answer, .. },
            HistoryEntry::Tool(call),
        ] = entries.as_slice()
        else {
            panic!("entradas inesperadas: {entries:?}");
        };
        assert_eq!((text.as_str(), answer.as_str()), ("crea a.txt", "Voy."));
        assert_eq!((call.state, call.output.as_str()), (ToolState::Failed, "no"));
        let (entries, truncated) = load(&path, 1).unwrap();
        assert!(truncated);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn keeps_the_pictures_of_a_message() {
        let projects = TempProjects::new("pictures");
        let path = projects.write(
            "s1",
            &[r#"{"type":"user","message":{"content":[{"type":"text","text":"mira\n[Image: source: C:\\x\\1.png]"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aG9sYQ=="}}]}}"#],
        );
        let (entries, _) = load(&path, 10).unwrap();
        let [HistoryEntry::User { text, pictures, .. }] = entries.as_slice() else {
            panic!("entradas inesperadas: {entries:?}");
        };
        assert_eq!((text.as_str(), pictures.len()), ("mira", 1));
    }
}
