//! Herramientas que la propia aplicación ofrece a Claude, como un servidor MCP que no es otro proceso: los
//! mensajes llegan por el mismo canal que los demás.

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::{Value, json};

use crate::{plan, protocol::PermissionRequest};

pub const SERVER: &str = "claulite";
const MOVE: &str = "change_directory";

/// Nombre con el que Claude Code conoce la herramienta para mover el chat.
pub fn move_tool() -> String {
    format!("mcp__{SERVER}__{MOVE}")
}

/// Reconoce la herramienta en los chats guardados, también con el nombre anterior de la aplicación. Solo sirve para
/// mostrarla: lo que se puede ejecutar se compara con `move_tool`.
pub fn is_move(tool: &str) -> bool {
    tool.starts_with("mcp__") && tool.rsplit("__").next() == Some(MOVE)
}

/// Herramientas que no necesitan el permiso de Claude Code.
pub fn allowed() -> String {
    format!("{},mcp__{SERVER}__{}", move_tool(), plan::TOOL)
}

/// Claude Code lo añade a las instrucciones de Claude.
const INSTRUCTIONS: &str = "La persona sigue tu trabajo en una lista de pasos que la ventana muestra bajo la \
    conversación. En cada encargo que pida cambiar archivos o ejecutar varias acciones, llama a update_plan con \
    todos los pasos en el mismo mensaje que tu primera herramienta, y después avanza la lista junto a la llamada \
    que empieza cada paso. Úsala en lugar de otras listas de tareas y no repitas los pasos en el texto. No la uses \
    para contestar una pregunta ni para algo de una sola acción.\n\n\
    Este chat trabaja en una carpeta, que decide sus instrucciones, su rama de Git y los \
    cambios y archivos que ve la persona. Si el trabajo pertenece a un proyecto que está o va a estar en otra \
    carpeta, crea la carpeta si falta y llama a change_directory antes de escribir en ella los archivos. No la \
    uses para leer o retocar algo suelto fuera de la carpeta actual.";

const DESCRIPTION: &str = "Propone mover este chat a otra carpeta, que pasará a ser su carpeta de trabajo. La \
    persona siempre decide si acepta. El cambio se hace al terminar la respuesta, así que hasta entonces hay que \
    usar rutas absolutas. Los archivos no se mueven y lo que siga en segundo plano se detiene.";

const PLAN_DESCRIPTION: &str = "Muestra a la persona los pasos del encargo y por cuál vas. Envíala siempre \
    junto a otra herramienta, nunca sola. Primera llamada: intro, una frase corta que dice qué vas a hacer, e \
    items, todos los pasos en orden, con frases cortas en el idioma de la persona, el primero in_progress y el \
    resto pending. Siguiente paso: {\"advance\": true}, que completa el actual y empieza el siguiente. Fuera de \
    orden: {\"done\": [2], \"start\": 4}, contando desde 1. Si el plan cambia, envía items de nuevo. Deja el \
    último paso in_progress: se completa solo al terminar la respuesta.";

/// Qué hacer con un mensaje de Claude Code para este servidor.
#[derive(Debug, PartialEq)]
pub enum Action {
    Reply(Value),
    /// Hay que preguntárselo a la persona.
    Ask(PermissionRequest),
    /// Claude ya no espera la respuesta a esta llamada.
    Cancel(Value),
}

/// `current` es la carpeta en la que trabaja el chat y `has_plan`, si ya se ve una lista de pasos.
pub fn receive(request_id: &str, message: &Value, current: Option<&Path>, has_plan: bool) -> Action {
    let id = &message["id"];
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"],
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        }),
        "tools/list" => json!({ "tools": [{
            "name": MOVE,
            "description": DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Ruta absoluta de una carpeta que ya existe" },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            // Sin esto Claude tendría que buscarla antes de saber que existe.
            "_meta": { "anthropic/alwaysLoad": true },
        }, {
            "name": plan::TOOL,
            "description": PLAN_DESCRIPTION,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "intro": { "type": "string" },
                    "items": { "type": "array", "minItems": 1, "maxItems": 12, "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string" },
                            "status": { "enum": ["pending", "in_progress", "completed"] },
                        },
                        "required": ["content", "status"],
                    }},
                    "advance": { "type": "boolean" },
                    "done": { "type": "array", "items": { "type": "integer" } },
                    "start": { "type": "integer" },
                },
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true },
            "_meta": { "anthropic/alwaysLoad": true },
        }]}),
        "tools/call" if params["name"] == MOVE => {
            let path = params["arguments"]["path"].as_str().unwrap_or_default();
            match target_folder(path, current) {
                Ok(folder) => {
                    return Action::Ask(PermissionRequest {
                        request_id: request_id.to_string(),
                        tool: move_tool(),
                        // La ruta ya resuelta: es la que se va a usar y la que hay que enseñar.
                        input: json!({ "path": folder }),
                        call: Some(id.clone()),
                    });
                }
                Err(error) => tool_result(&error, true),
            }
        }
        // La lista ya se actualizó al ver la llamada en la conversación.
        "tools/call" if params["name"] == plan::TOOL => match has_plan {
            true => tool_result("Lista actualizada.", false),
            false => tool_result("No hay ninguna lista: envía primero intro e items.", true),
        },
        "notifications/cancelled" => return Action::Cancel(params["requestId"].clone()),
        method if method.starts_with("notifications/") || method == "ping" => json!({}),
        method => {
            let error = json!({ "code": -32601, "message": format!("claulite no admite «{method}»") });
            return Action::Reply(envelope(
                request_id,
                json!({ "jsonrpc": "2.0", "id": id, "error": error }),
            ));
        }
    };
    Action::Reply(reply(request_id, id, result))
}

/// Carpeta que Claude pide en una petición de `change_directory`.
pub fn requested_folder(request: &PermissionRequest) -> Option<PathBuf> {
    // Sin `call` es un permiso corriente, aunque la herramienta se llame igual.
    request.call.as_ref()?;
    request.input["path"].as_str().map(PathBuf::from)
}

/// Le cuenta a Claude lo que ha decidido la persona.
pub(crate) fn move_response(request_id: &str, call: &Value, accepted: bool) -> Value {
    let text = if accepted {
        "La persona ha aceptado. El chat pasará a esa carpeta al terminar esta respuesta; hasta entonces sigue \
         en la actual, así que usa rutas absolutas."
    } else {
        "La persona prefiere que el chat siga en la carpeta actual. No lo propongas otra vez para esta tarea."
    };
    reply(request_id, call, tool_result(text, false))
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

fn reply(request_id: &str, id: &Value, result: Value) -> Value {
    // Las notificaciones no tienen identificador, pero Claude Code espera igualmente una respuesta.
    let id = if id.is_null() { json!(0) } else { id.clone() };
    envelope(request_id, json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn envelope(request_id: &str, response: Value) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": { "mcp_response": response } }
    })
}

/// Comprueba la carpeta que propone Claude. El error es para Claude.
fn target_folder(path: &str, current: Option<&Path>) -> Result<PathBuf, String> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("La ruta tiene que ser absoluta.".into());
    }
    // Consultar una carpeta de red ya enviaría las credenciales de Windows a ese equipo.
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && !matches!(prefix.kind(), Prefix::Disk(_))
    {
        return Err("Solo se admiten carpetas de este equipo.".into());
    }
    if !path.is_dir() {
        return Err(format!("La carpeta {} no existe. Créala antes de mover el chat.", path.display()));
    }
    let folder = real_path(path);
    if current.is_some_and(|current| real_path(current) == folder) {
        return Err("El chat ya está en esa carpeta.".into());
    }
    Ok(folder)
}

/// Ruta tal como está en el disco: con sus mayúsculas y sin enlaces ni `..`.
fn real_path(path: &Path) -> PathBuf {
    let Ok(real) = path.canonicalize() else { return path.to_path_buf() };
    if !cfg!(windows) {
        return real;
    }
    // Windows la devuelve como `\\?\C:\…`, que casi ningún programa entiende.
    match real.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(short) if !short.starts_with("UNC") => PathBuf::from(short),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol;

    fn call(path: &Path) -> Value {
        json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": MOVE, "arguments": { "path": path } } })
    }

    fn result(action: Action) -> Value {
        let Action::Reply(reply) = action else { panic!("se esperaba una respuesta: {action:?}") };
        assert_eq!(reply["response"]["request_id"], "r");
        reply["response"]["response"]["mcp_response"].clone()
    }

    #[test]
    fn recognizes_the_move_tool_under_the_old_name() {
        assert!(is_move(&move_tool()) && is_move("mcp__agent-lite__change_directory"));
        assert!(!is_move("change_directory") && !is_move("mcp__docs__read"));
    }

    #[test]
    fn presents_itself_and_its_tool() {
        let hello = json!({ "id": 1, "method": "initialize", "params": { "protocolVersion": "v" } });
        let answer = result(receive("r", &hello, None, false));
        assert_eq!((&answer["id"], &answer["result"]["protocolVersion"]), (&json!(1), &json!("v")));
        let list = result(receive("r", &json!({ "id": 2, "method": "tools/list" }), None, false));
        assert_eq!(list["result"]["tools"][0]["name"], MOVE);
        let ready = result(receive("r", &json!({ "method": "notifications/initialized" }), None, false));
        assert!(ready["result"].is_object());
        let unknown = result(receive("r", &json!({ "id": 3, "method": "prompts/list" }), None, false));
        assert_eq!((&unknown["id"], &unknown["error"]["code"]), (&json!(3), &json!(-32601)));
    }

    #[test]
    fn asks_before_moving_and_reports_the_decision() {
        let folder = real_path(&std::env::temp_dir());
        // Con una vuelta de más: se enseña la carpeta de verdad.
        let indirect = folder.join("..").join(folder.file_name().unwrap());
        let Action::Ask(request) = receive("r", &call(&indirect), None, false) else {
            panic!("no ha preguntado")
        };
        assert_eq!(requested_folder(&request), Some(folder));
        for (accepted, text) in [(true, "ha aceptado"), (false, "siga en la carpeta actual")] {
            let answer = protocol::permission_response(&request, accepted);
            let answer = &answer["response"]["response"]["mcp_response"];
            assert_eq!(answer["id"], 7);
            assert!(answer["result"]["content"][0]["text"].as_str().unwrap().contains(text));
        }
    }

    #[test]
    fn rejects_folders_it_cannot_use() {
        let here = std::env::temp_dir();
        let missing = here.join("claulite-no-existe");
        let mut cases = vec![(Path::new("relativa"), None), (&missing, None), (&here, Some(here.as_path()))];
        if cfg!(windows) {
            cases.push((Path::new(r"\\servidor\carpeta"), None));
            cases.push((Path::new(r"\\?\UNC\servidor\carpeta"), None));
        }
        for (path, current) in cases {
            assert_eq!(
                result(receive("r", &call(path), current, false))["result"]["isError"],
                true,
                "{path:?}"
            );
        }
    }

    #[test]
    fn a_normal_permission_never_moves_the_chat() {
        let request = PermissionRequest {
            request_id: "r".into(),
            tool: move_tool(),
            input: json!({ "path": "C:/x" }),
            call: None,
        };
        assert_eq!(requested_folder(&request), None);
    }

    #[test]
    fn a_plan_needs_its_steps_before_advancing() {
        let message = json!({ "id": 7, "method": "tools/call",
            "params": { "name": plan::TOOL, "arguments": { "advance": true } } });
        for has_plan in [true, false] {
            let answer = result(receive("r", &message, None, has_plan));
            assert_eq!(answer["result"]["isError"], !has_plan);
        }
    }

    #[test]
    fn notices_cancelled_calls() {
        let message = json!({ "method": "notifications/cancelled", "params": { "requestId": 7 } });
        assert_eq!(receive("r", &message, None, false), Action::Cancel(json!(7)));
    }
}
