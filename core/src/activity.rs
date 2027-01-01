//! Lo que hace Claude con sus herramientas: resumen legible, resultado y cambios en los archivos.

use std::path::{Path, PathBuf};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::Value;

/// Texto que se conserva de cada resultado. Algunos ocupan megas y no caben enteros en pantalla.
const OUTPUT_CHARS: usize = 8_000;
/// Líneas que se conservan de cada cambio; los totales cuentan todas.
const PATCH_LINES: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolState {
    Running,
    Done,
    Failed,
}

/// Imagen incrustada en un mensaje, sin descodificar.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    pub path: PathBuf,
    pub created: bool,
    pub deleted: bool,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<(LineKind, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub output: String,
    pub state: ToolState,
    /// Una edición toca un archivo; un comando puede tocar muchos.
    pub patches: Vec<Patch>,
    pub pictures: Vec<Picture>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub is_error: bool,
    pub output: String,
    /// Una edición toca un archivo; un comando puede tocar muchos.
    pub patches: Vec<Patch>,
    pub pictures: Vec<Picture>,
}

/// Archivo tocado en una respuesta, con la suma de todos sus cambios.
#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    pub path: PathBuf,
    pub created: bool,
    pub deleted: bool,
    pub added: usize,
    pub removed: usize,
}

impl ToolCall {
    pub fn new(id: String, name: String, input: Value) -> Self {
        Self {
            id,
            name,
            input,
            output: String::new(),
            state: ToolState::Running,
            patches: Vec::new(),
            pictures: Vec::new(),
        }
    }

    pub fn finish(&mut self, result: ToolResult) {
        self.state = if result.is_error { ToolState::Failed } else { ToolState::Done };
        self.output = result.output;
        self.patches = result.patches;
        self.pictures = result.pictures;
    }

    pub fn is_command(&self) -> bool {
        matches!(self.name.as_str(), "Bash" | "PowerShell")
    }

    fn file(&self) -> Option<String> {
        let path = ["file_path", "notebook_path"].iter().find_map(|key| self.input[*key].as_str())?;
        Some(file_name(Path::new(path)))
    }

    /// Una línea para la lista desplegada.
    pub fn title(&self) -> String {
        let text = |key: &str| self.input[key].as_str().map(first_line).filter(|text| !text.is_empty());
        if self.is_command() {
            return text("description").or_else(|| text("command")).unwrap_or_else(|| "Comando".into());
        }
        if crate::app_tools::is_move(&self.name) {
            return text("path").map_or_else(
                || "Propuso mover el chat".into(),
                |path| format!("Propuso mover el chat a {path}"),
            );
        }
        match (self.name.as_str(), self.file()) {
            ("Read", Some(file)) => format!("Leyó {file}"),
            ("Write", Some(file)) if self.patches.iter().any(|patch| patch.created) => {
                format!("Creó {file}")
            }
            ("Write", Some(file)) => format!("Escribió {file}"),
            (_, Some(file)) => format!("Editó {file}"),
            _ => {
                let detail = ["description", "pattern", "query", "url", "skill", "path", "prompt"]
                    .iter()
                    .find_map(|key| text(key));
                match detail {
                    Some(detail) => format!("{}: {detail}", tool_label(&self.name)),
                    None => tool_label(&self.name),
                }
            }
        }
    }

    /// Lo que está haciendo, para la línea que se ve mientras trabaja.
    pub fn doing(&self) -> String {
        let text = |key: &str| self.input[key].as_str().map(first_line).filter(|text| !text.is_empty());
        let with = |verb: &str, detail: Option<String>| match detail {
            Some(detail) => format!("{verb} «{detail}»"),
            None => format!("{verb}…"),
        };
        if crate::app_tools::is_move(&self.name) {
            return "Proponiendo mover el chat".into();
        }
        match (self.name.as_str(), self.file()) {
            ("Read", Some(file)) => format!("Leyendo {file}"),
            ("Write", Some(file)) => format!("Escribiendo {file}"),
            (_, Some(file)) => format!("Editando {file}"),
            ("Bash" | "PowerShell", _) => with("Ejecutando", text("description").or_else(|| text("command"))),
            ("Grep" | "Glob" | "LS", _) => with("Buscando", text("pattern")),
            ("WebSearch" | "WebFetch", _) => {
                with("Consultando la web", text("query").or_else(|| text("url")))
            }
            ("Agent" | "Task", _) => with("Trabajando con un agente", text("description")),
            (name, _) => format!("Usando {}", tool_label(name)),
        }
    }

    /// Lo que se pidió, completo: el comando o los datos de la herramienta. Vacío si ya lo dice el título.
    pub fn request(&self) -> String {
        if self.is_command() {
            return self.input["command"].as_str().unwrap_or_default().to_string();
        }
        if self.file().is_some() {
            return String::new();
        }
        crate::protocol::permission_detail(&self.input)
    }
}

/// Lo que hace Claude mientras genera los datos de una herramienta.
pub fn preparing(tool: &str) -> &'static str {
    match tool {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => "Preparando los cambios",
        "Bash" | "PowerShell" => "Preparando un comando",
        tool if crate::plan::is_update(tool) => "Organizando los pasos",
        _ => "Preparando el siguiente paso",
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let short: String = line.chars().take(120).collect();
    if short.len() < line.len() { format!("{short}…") } else { short }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}

/// Nombre corto: las herramientas de un servidor MCP se llaman `mcp__servidor__herramienta`.
fn tool_label(name: &str) -> String {
    name.rsplit("__").next().unwrap_or(name).replace('_', " ")
}

/// Resume una tanda de herramientas: «Leyó y editó a.rs, ejecutó 2 comandos, 1 falló».
pub fn summary(calls: &[ToolCall]) -> String {
    #[derive(PartialEq)]
    enum Kind {
        Read,
        Edit,
        Create,
        Command,
        Search,
        Web,
        Agent,
        Move,
        Other(String),
    }
    let mut groups: Vec<(Kind, usize, Vec<String>)> = Vec::new();
    for call in calls {
        let file = call.file();
        let kind = match call.name.as_str() {
            "Read" if file.is_some() => Kind::Read,
            "Write" if call.patches.iter().any(|patch| patch.created) => Kind::Create,
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Kind::Edit,
            "Bash" | "PowerShell" => Kind::Command,
            "Grep" | "Glob" | "LS" => Kind::Search,
            "WebSearch" | "WebFetch" => Kind::Web,
            "Agent" | "Task" => Kind::Agent,
            name if crate::app_tools::is_move(name) => Kind::Move,
            name => Kind::Other(tool_label(name)),
        };
        let index = groups.iter().position(|(other, ..)| *other == kind).unwrap_or_else(|| {
            groups.push((kind, 0, Vec::new()));
            groups.len() - 1
        });
        let (_, count, files) = &mut groups[index];
        *count += 1;
        if let Some(file) = file
            && !files.contains(&file)
        {
            files.push(file);
        }
    }
    let plural = |count: usize, one: &str, many: &str| {
        if count == 1 { one.to_string() } else { many.replace('#', &count.to_string()) }
    };
    let names = |verb: &str, files: &[String]| match files {
        [file] => format!("{verb} {file}"),
        files => format!("{verb} {} archivos", files.len()),
    };
    let mut parts: Vec<String> = groups
        .iter()
        .map(|(kind, count, files)| match kind {
            Kind::Read => names("leyó", files),
            Kind::Edit => names("editó", files),
            Kind::Create => names("creó", files),
            Kind::Command => plural(*count, "ejecutó un comando", "ejecutó # comandos"),
            Kind::Search => "buscó en los archivos".into(),
            Kind::Web => "consultó la web".into(),
            Kind::Agent => plural(*count, "lanzó un agente", "lanzó # agentes"),
            Kind::Move => "propuso mover el chat".into(),
            Kind::Other(name) if *count == 1 => format!("usó {name}"),
            Kind::Other(name) => format!("usó {name} {count} veces"),
        })
        .collect();
    // Los comandos no dicen en su nombre qué archivos cambian.
    let changed = changes(calls.iter().filter(|call| call.is_command()));
    if !changed.is_empty() {
        let files: Vec<_> = changed.iter().map(|file| file_name(&file.path)).collect();
        parts.push(names("cambió", &files));
    }
    let failed = calls.iter().filter(|call| call.state == ToolState::Failed).count();
    if failed > 0 {
        parts.push(plural(failed, "1 falló", "# fallaron"));
    }
    let text = parts.join(", ");
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Suma los cambios por archivo, en el orden en que se tocaron. Lo que se crea y se borra no cuenta.
pub fn changes<'a>(calls: impl Iterator<Item = &'a ToolCall>) -> Vec<FileChange> {
    let mut files: Vec<FileChange> = Vec::new();
    for patch in calls.flat_map(|call| &call.patches) {
        match files.iter_mut().find(|file| file.path == patch.path) {
            Some(file) => {
                file.added += patch.added;
                file.removed += patch.removed;
                file.deleted = patch.deleted;
            }
            None => files.push(FileChange {
                path: patch.path.clone(),
                created: patch.created,
                deleted: patch.deleted,
                added: patch.added,
                removed: patch.removed,
            }),
        }
    }
    files.retain(|file| !(file.created && file.deleted));
    files
}

/// Resultados de un mensaje `user`, tanto del canal en directo como de un chat guardado.
pub fn results(message: &Value) -> Vec<ToolResult> {
    let blocks = message["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let found: Vec<_> = blocks.iter().filter(|block| block["type"] == "tool_result").collect();
    // Los detalles van aparte y solo sirven si el mensaje trae un único resultado.
    let detail = match (&message["toolUseResult"], &message["tool_use_result"]) {
        _ if found.len() != 1 => &Value::Null,
        (Value::Null, live) => live,
        (saved, _) => saved,
    };
    found
        .into_iter()
        .map(|block| ToolResult {
            id: block["tool_use_id"].as_str().unwrap_or_default().to_string(),
            is_error: block["is_error"] == true,
            output: shorten(&block_text(&block["content"])),
            patches: patches(detail),
            pictures: pictures(&block["content"]),
        })
        .collect()
}

fn block_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_CHARS) {
        Some((end, _)) => format!("{}\n… (recortado)", &text[..end]),
        None => text.to_string(),
    }
}

/// Imágenes de una lista de bloques.
pub fn pictures(content: &Value) -> Vec<Picture> {
    let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
    blocks
        .iter()
        .filter(|block| block["type"] == "image" && block["source"]["type"] == "base64")
        .filter_map(|block| {
            let source = &block["source"];
            Some(Picture {
                mime: source["media_type"].as_str()?.to_string(),
                bytes: BASE64_STANDARD.decode(source["data"].as_str()?).ok()?,
            })
        })
        .collect()
}

/// Cambios de un resultado: los de una edición o los que hizo un comando.
fn patches(detail: &Value) -> Vec<Patch> {
    let command = &detail["bashEditDiff"];
    if command.is_object() { command_patches(command) } else { edit_patch(detail).into_iter().collect() }
}

fn edit_patch(detail: &Value) -> Option<Patch> {
    let mut patch = Patch::new(detail["filePath"].as_str()?);
    patch.created = detail["type"] == "create";
    let hunks = detail["structuredPatch"].as_array()?;
    if patch.created {
        // Un archivo nuevo no trae diferencias, sino su contenido.
        for line in detail["content"].as_str().unwrap_or_default().lines() {
            patch.push(LineKind::Added, line);
        }
    } else {
        patch.push_hunks(hunks);
    }
    Some(patch)
}

/// Claude Code da la lista completa de archivos con sus totales, pero las líneas solo de los primeros.
fn command_patches(diff: &Value) -> Vec<Patch> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut patches: Vec<Patch> = list(&diff["files"])
        .iter()
        .filter_map(|file| {
            let mut patch = Patch::new(file["filePath"].as_str()?);
            patch.created = file["created"] == true;
            patch.deleted = file["deleted"] == true;
            patch.push_hunks(&list(&file["hunks"]));
            Some(patch)
        })
        .collect();
    let (created, deleted) = (list(&diff["createdFiles"]), list(&diff["deletedFiles"]));
    let totals = list(&diff["changedLines"]);
    for (index, name) in list(&diff["changedFiles"]).iter().enumerate() {
        let Some(path) = name.as_str() else { continue };
        let position = patches.iter().position(|patch| patch.path == Path::new(path)).unwrap_or_else(|| {
            patches.push(Patch::new(path));
            patches.len() - 1
        });
        let patch = &mut patches[position];
        patch.created |= created.contains(name);
        patch.deleted |= deleted.contains(name);
        if let Some(total) = totals.get(index) {
            let count = |key: &str| total[key].as_u64().unwrap_or(0) as usize;
            (patch.added, patch.removed) = (count("added"), count("removed"));
        }
    }
    patches
}

impl Patch {
    fn new(path: &str) -> Self {
        let path = PathBuf::from(path);
        Self { path, created: false, deleted: false, added: 0, removed: 0, lines: Vec::new() }
    }

    fn push(&mut self, kind: LineKind, text: &str) {
        match kind {
            LineKind::Added => self.added += 1,
            LineKind::Removed => self.removed += 1,
            LineKind::Context => {}
        }
        if self.lines.len() < PATCH_LINES {
            self.lines.push((kind, text.to_string()));
        }
    }

    fn push_hunks(&mut self, hunks: &[Value]) {
        for line in hunks.iter().filter_map(|hunk| hunk["lines"].as_array()).flatten() {
            let line = line.as_str().unwrap_or_default();
            match line.as_bytes().first() {
                Some(b'+') => self.push(LineKind::Added, &line[1..]),
                Some(b'-') => self.push(LineKind::Removed, &line[1..]),
                Some(b' ') => self.push(LineKind::Context, &line[1..]),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, input: Value) -> ToolCall {
        let mut call = ToolCall::new("id".into(), name.into(), input);
        call.state = ToolState::Done;
        call
    }

    #[test]
    fn summarizes_a_batch_of_tools() {
        let mut failed = call("Bash", json!({ "command": "false" }));
        failed.state = ToolState::Failed;
        let calls = [
            call("Read", json!({ "file_path": "/x/a.rs" })),
            call("Edit", json!({ "file_path": "/x/a.rs" })),
            call("Edit", json!({ "file_path": "/x/b.rs" })),
            call("Bash", json!({ "command": "ls" })),
            failed,
            call("mcp__docs__read_page", json!({})),
        ];
        assert_eq!(
            summary(&calls),
            "Leyó a.rs, editó 2 archivos, ejecutó 2 comandos, usó read page, 1 falló"
        );
        assert_eq!(summary(&[]), "");
    }

    #[test]
    fn titles_say_what_was_done() {
        let command = call("Bash", json!({ "command": "ls\nrm x", "description": "Lista" }));
        assert_eq!((command.title().as_str(), command.request().as_str()), ("Lista", "ls\nrm x"));
        assert_eq!(call("Read", json!({ "file_path": "/x/a.rs" })).title(), "Leyó a.rs");
        assert_eq!(call("Grep", json!({ "pattern": "foo" })).title(), "Grep: foo");
        assert_eq!(call("Bash", json!({})).title(), "Comando");
    }

    #[test]
    fn says_what_it_is_doing() {
        let doing = |name, input| call(name, input).doing();
        assert_eq!(doing("Edit", json!({ "file_path": "/x/a.rs" })), "Editando a.rs");
        assert_eq!(doing("Bash", json!({ "command": "ls", "description": "Lista" })), "Ejecutando «Lista»");
        assert_eq!(doing("WebSearch", json!({})), "Consultando la web…");
        assert_eq!(doing("mcp__docs__read_page", json!({})), "Usando read page");
        assert_eq!(preparing("Write"), "Preparando los cambios");
    }

    #[test]
    fn reads_patches_live_and_saved() {
        let content = json!([{ "type": "tool_result", "tool_use_id": "t", "content": "ok" }]);
        let edit = json!({ "filePath": "/x/a.rs", "structuredPatch": [
            { "lines": [" a", "-b", "+c", "+ñ", "\\ No newline at end of file"] },
        ]});
        for key in ["toolUseResult", "tool_use_result"] {
            let message = json!({ "message": { "content": content }, key: edit });
            let patch = results(&message).remove(0).patches.remove(0);
            assert_eq!((patch.added, patch.removed, patch.created), (2, 1, false));
            assert_eq!(patch.lines[3], (LineKind::Added, "ñ".into()));
        }
        let create =
            json!({ "type": "create", "filePath": "/x/n.rs", "content": "1\n2\n", "structuredPatch": [] });
        let message = json!({ "message": { "content": content }, "toolUseResult": create });
        let patch = results(&message).remove(0).patches.remove(0);
        assert_eq!((patch.added, patch.created), (2, true));
    }

    #[test]
    fn adds_up_changes_by_file() {
        let edit = |path: &str, added, created, deleted| {
            let mut call = call("Edit", json!({}));
            call.patches = vec![Patch { added, removed: 1, created, deleted, ..Patch::new(path) }];
            call
        };
        let files = changes(
            [
                edit("a", 2, false, false),
                edit("b", 1, true, false),
                edit("temporary", 9, true, false),
                edit("a", 3, false, false),
                edit("temporary", 0, false, true),
            ]
            .iter(),
        );
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].added, files[0].removed), (5, 2));
        assert!(files[1].created);
    }

    #[test]
    fn counts_files_changed_by_commands() {
        let diff = json!({
            "files": [{ "filePath": "/x/a.rs", "hunks": [{ "lines": ["-a", "+b"] }] }],
            "moreFiles": 2,
            "changedFiles": ["/x/a.rs", "/x/new.rs", "/x/old.rs"],
            "changedLines": [
                { "added": 1, "removed": 1 }, { "added": 70, "removed": 0 }, { "added": 0, "removed": 8 },
            ],
            "createdFiles": ["/x/new.rs"],
            "deletedFiles": ["/x/old.rs"],
        });
        let message = json!({
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "id", "content": "ok" }] },
            "toolUseResult": { "stdout": "ok", "bashEditDiff": diff },
        });
        let mut command = call("Bash", json!({ "command": "./generate" }));
        command.finish(results(&message).remove(0));
        let files = changes([command.clone()].iter());
        assert_eq!(files.len(), 3);
        assert_eq!((files[0].added, files[0].removed), (1, 1));
        assert!(files[1].created && files[1].added == 70);
        assert!(files[2].deleted && files[2].removed == 8);
        assert_eq!(command.patches[0].lines.len(), 2);
        assert_eq!(summary(&[command]), "Ejecutó un comando, cambió 3 archivos");
        // Si Claude Code no pudo calcularlos, no hay cambios que contar.
        assert!(command_patches(&json!({ "files": [], "unavailable": true })).is_empty());
    }

    #[test]
    fn keeps_pictures_and_shortens_long_output() {
        let content = json!([
            { "type": "text", "text": "ñ".repeat(OUTPUT_CHARS + 1) },
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aG9sYQ==" } },
        ]);
        let message = json!({ "message": { "content": [
            { "type": "tool_result", "tool_use_id": "t", "is_error": true, "content": content },
        ]}});
        let result = results(&message).remove(0);
        assert!(result.is_error && result.output.ends_with("(recortado)"));
        assert_eq!(result.pictures[0].bytes, b"hola");
    }
}
