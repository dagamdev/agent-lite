//! Herramientas que la propia aplicación ofrece a Claude, como un servidor MCP que no es otro proceso: los
//! mensajes llegan por el mismo canal que los demás.

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::{Value, json};

use crate::protocol::PermissionRequest;

pub const SERVER: &str = "agent-lite";
const MOVE: &str = "change_directory";

/// Nombre con el que Claude Code conoce la herramienta para mover el chat.
pub fn move_tool() -> String {
    format!("mcp__{SERVER}__{MOVE}")
}

/// Claude Code lo añade a las instrucciones de Claude.
const INSTRUCTIONS: &str = "Este chat trabaja en una carpeta, que decide sus instrucciones, su rama de Git y los \
    cambios y archivos que ve la persona. Si el trabajo pertenece a un proyecto que está o va a estar en otra \
    carpeta, crea la carpeta si falta y llama a change_directory antes de escribir en ella los archivos. No la \
    uses para leer o retocar algo suelto fuera de la carpeta actual.";

const DESCRIPTION: &str = "Propone mover este chat a otra carpeta, que pasará a ser su carpeta de trabajo. La \
    persona siempre decide si acepta. El cambio se hace al terminar la respuesta, así que hasta entonces hay que \
    usar rutas absolutas. Los archivos no se mueven y lo que siga en segundo plano se detiene.";

/// Qué hacer con un mensaje de Claude Code para este servidor.
#[derive(Debug, PartialEq)]
pub enum Action {
    Reply(Value),
    /// Hay que preguntárselo a la persona.
    Ask(PermissionRequest),
    /// Claude ya no espera la respuesta a esta llamada.
    Cancel(Value),
}

/// `current` es la carpeta en la que trabaja el chat.
pub fn receive(request_id: &str, message: &Value, current: Option<&Path>) -> Action {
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
        "notifications/cancelled" => return Action::Cancel(params["requestId"].clone()),
        method if method.starts_with("notifications/") || method == "ping" => json!({}),
        method => {
            let error = json!({ "code": -32601, "message": format!("agent-lite no admite «{method}»") });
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
    fn presents_itself_and_its_tool() {
        let hello = json!({ "id": 1, "method": "initialize", "params": { "protocolVersion": "v" } });
        let answer = result(receive("r", &hello, None));
        assert_eq!((&answer["id"], &answer["result"]["protocolVersion"]), (&json!(1), &json!("v")));
        let list = result(receive("r", &json!({ "id": 2, "method": "tools/list" }), None));
        assert_eq!(list["result"]["tools"][0]["name"], MOVE);
        let ready = result(receive("r", &json!({ "method": "notifications/initialized" }), None));
        assert!(ready["result"].is_object());
        let unknown = result(receive("r", &json!({ "id": 3, "method": "prompts/list" }), None));
        assert_eq!((&unknown["id"], &unknown["error"]["code"]), (&json!(3), &json!(-32601)));
    }

    #[test]
    fn asks_before_moving_and_reports_the_decision() {
        let folder = real_path(&std::env::temp_dir());
        // Con una vuelta de más: se enseña la carpeta de verdad.
        let indirect = folder.join("..").join(folder.file_name().unwrap());
        let Action::Ask(request) = receive("r", &call(&indirect), None) else { panic!("no ha preguntado") };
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
        let missing = here.join("agent-lite-no-existe");
        let mut cases = vec![(Path::new("relativa"), None), (&missing, None), (&here, Some(here.as_path()))];
        if cfg!(windows) {
            cases.push((Path::new(r"\\servidor\carpeta"), None));
            cases.push((Path::new(r"\\?\UNC\servidor\carpeta"), None));
        }
        for (path, current) in cases {
            assert_eq!(result(receive("r", &call(path), current))["result"]["isError"], true, "{path:?}");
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
    fn notices_cancelled_calls() {
        let message = json!({ "method": "notifications/cancelled", "params": { "requestId": 7 } });
        assert_eq!(receive("r", &message, None), Action::Cancel(json!(7)));
    }
}
