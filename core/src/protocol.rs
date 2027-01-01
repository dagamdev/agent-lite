//! Mensajes JSON (uno por línea) que se intercambian con `claude --print` en modo `stream-json`.

use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::{Value, json};

use crate::{
    activity::{self, Picture, ToolResult},
    app_tools,
    info::{self, Applied, ContextUsage, Info},
    usage::{self, Usage},
};

/// Petición a Claude Code que no pasa por el modelo, así que no gasta límite.
#[derive(Debug, Clone, PartialEq)]
pub enum Query {
    /// Modelos y comandos disponibles.
    Info,
    /// Lo mismo, y además ofrece a Claude las herramientas de la aplicación. Tiene que ser lo primero que se envía.
    Start,
    /// Modelo y esfuerzo en uso.
    Applied,
    Usage,
    Context,
    SetMode(String),
    SetModel(String),
    SetEffort(String),
}

impl Query {
    /// Principio del identificador: la respuesta lo devuelve y dice a qué petición contesta.
    fn prefix(&self) -> &'static str {
        match self {
            Query::Info | Query::Start => "info",
            Query::Applied => "applied",
            Query::Usage => "usage",
            Query::Context => "context",
            Query::SetMode(_) => "mode",
            Query::SetModel(_) => "model",
            Query::SetEffort(_) => "effort",
        }
    }
}

/// Pregunta con opciones que hace Claude con `AskUserQuestion`.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub text: String,
    pub multiple: bool,
    /// Etiqueta y explicación.
    pub options: Vec<(String, String)>,
}

/// Petición de permiso que Claude Code deja en espera hasta que se responde.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool: String,
    pub input: Value,
    /// Solo en las herramientas de la aplicación: identificador de la llamada que espera el resultado.
    pub call: Option<Value>,
}

/// Lo que está generando Claude. Se sabe antes de que esté completo.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Thinking,
    Writing,
    /// Los datos para una herramienta. Los de un archivo largo pueden tardar.
    Preparing(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Ready {
        model: String,
        session_id: String,
        mode: String,
    },
    /// Cambió el modo de permisos, también si lo cambia Claude al aprobar un plan.
    Mode(String),
    Stage(Stage),
    TextDelta(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult(ToolResult),
    Permission(PermissionRequest),
    PermissionCancelled {
        request_id: String,
    },
    /// Mensaje para las herramientas de la aplicación.
    AppTool {
        request_id: String,
        message: Value,
    },
    /// Petición de control que no sabemos atender: hay que contestarla para no bloquear a Claude.
    UnsupportedRequest {
        request_id: String,
        subtype: String,
    },
    /// Sin datos si la cuenta no tiene límites de plan o no se han podido consultar.
    Usage(Option<Usage>),
    Info(Info),
    Applied(Applied),
    Context(Option<ContextUsage>),
    /// Claude Code no aceptó un cambio de modo, modelo o esfuerzo.
    ChangeRejected(String),
    TurnEnded {
        error: Option<String>,
    },
    Exited {
        detail: String,
    },
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// Convierte una línea en eventos. Lo que no se reconoce se ignora: el formato crece con cada versión.
pub fn parse_line(line: &str) -> Vec<Event> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    // Los subagentes comparten el canal; su texto no pertenece a la conversación principal.
    let from_subagent = message["parent_tool_use_id"].is_string();

    match message["type"].as_str().unwrap_or_default() {
        "system" if message["subtype"] == "init" => vec![Event::Ready {
            model: text_of(&message["model"]),
            session_id: text_of(&message["session_id"]),
            mode: text_of(&message["permissionMode"]),
        }],
        "system" if message["subtype"] == "status" && message["permissionMode"].is_string() => {
            vec![Event::Mode(text_of(&message["permissionMode"]))]
        }
        "stream_event" if !from_subagent => {
            let event = &message["event"];
            let block = &event["content_block"];
            match (event["type"].as_str(), block["type"].as_str()) {
                (Some("content_block_delta"), _) if event["delta"]["type"] == "text_delta" => {
                    vec![Event::TextDelta(text_of(&event["delta"]["text"]))]
                }
                (Some("content_block_start"), Some("thinking" | "redacted_thinking")) => {
                    vec![Event::Stage(Stage::Thinking)]
                }
                (Some("content_block_start"), Some("text")) => vec![Event::Stage(Stage::Writing)],
                (Some("content_block_start"), Some("tool_use")) => {
                    vec![Event::Stage(Stage::Preparing(text_of(&block["name"])))]
                }
                _ => Vec::new(),
            }
        }
        "assistant" if !from_subagent => blocks(&message, "tool_use")
            .map(|block| Event::ToolUse {
                id: text_of(&block["id"]),
                name: text_of(&block["name"]),
                input: block["input"].clone(),
            })
            .collect(),
        "user" if !from_subagent => activity::results(&message).into_iter().map(Event::ToolResult).collect(),
        "control_request" => {
            let request_id = text_of(&message["request_id"]);
            let request = &message["request"];
            match request["subtype"].as_str().unwrap_or_default() {
                "can_use_tool" => vec![Event::Permission(PermissionRequest {
                    request_id,
                    tool: text_of(&request["tool_name"]),
                    input: request["input"].clone(),
                    call: None,
                })],
                "mcp_message" if request["server_name"] == app_tools::SERVER => {
                    vec![Event::AppTool { request_id, message: request["message"].clone() }]
                }
                subtype => vec![Event::UnsupportedRequest { request_id, subtype: subtype.to_string() }],
            }
        }
        "control_cancel_request" => {
            vec![Event::PermissionCancelled { request_id: text_of(&message["request_id"]) }]
        }
        "control_response" => {
            let response = &message["response"];
            let failed = response["subtype"] == "error";
            let kind = response["request_id"].as_str().and_then(|id| id.split('-').next());
            let body = &response["response"];
            match kind.unwrap_or_default() {
                "usage" => vec![Event::Usage(usage::parse(body))],
                "context" => vec![Event::Context(info::parse_context(body))],
                "info" if !failed => vec![Event::Info(info::parse_info(body))],
                "applied" => info::parse_applied(body).map(Event::Applied).into_iter().collect(),
                "mode" | "model" | "effort" if failed => {
                    vec![Event::ChangeRejected(text_of(&response["error"]))]
                }
                _ => Vec::new(),
            }
        }
        "result" => {
            let failed = message["is_error"].as_bool().unwrap_or(false)
                || message["subtype"].as_str().is_some_and(|s| s != "success");
            let error = failed.then(|| {
                let detail = text_of(&message["result"]);
                if detail.is_empty() { text_of(&message["subtype"]) } else { detail }
            });
            vec![Event::TurnEnded { error }]
        }
        _ => Vec::new(),
    }
}

fn blocks<'a>(message: &'a Value, kind: &'static str) -> impl Iterator<Item = &'a Value> {
    message["message"]["content"].as_array().into_iter().flatten().filter(move |block| block["type"] == kind)
}

/// Mensaje de la persona. Los PDF se envían como documentos; lo demás, como imágenes.
pub fn user_message(text: &str, pictures: &[Picture]) -> Value {
    let mut content: Vec<Value> = pictures
        .iter()
        .map(|picture| {
            let kind = if picture.mime == "application/pdf" { "document" } else { "image" };
            let data = BASE64_STANDARD.encode(&picture.bytes);
            json!({ "type": kind, "source": { "type": "base64", "media_type": picture.mime, "data": data } })
        })
        .collect();
    let content = if content.is_empty() {
        json!(text)
    } else {
        if !text.is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
        json!(content)
    };
    json!({ "type": "user", "message": { "role": "user", "content": content } })
}

pub fn interrupt(request_id: &str) -> Value {
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": { "subtype": "interrupt" }
    })
}

pub fn query(number: u64, query: &Query) -> Value {
    let request = match query {
        Query::Info => json!({ "subtype": "initialize" }),
        Query::Start => json!({ "subtype": "initialize", "sdkMcpServers": [app_tools::SERVER] }),
        Query::Applied => json!({ "subtype": "get_settings" }),
        // Sin el análisis de los chats guardados, que es lento y aquí no se usa.
        Query::Usage => json!({ "subtype": "get_usage", "skip_behaviors": true }),
        Query::Context => json!({ "subtype": "get_context_usage", "detail": "summary" }),
        Query::SetMode(mode) => json!({ "subtype": "set_permission_mode", "mode": mode }),
        Query::SetModel(model) => json!({ "subtype": "set_model", "model": model }),
        Query::SetEffort(effort) => {
            json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": effort } })
        }
    };
    json!({
        "type": "control_request",
        "request_id": format!("{}-{number}", query.prefix()),
        "request": request
    })
}

/// Preguntas de una petición de `AskUserQuestion`. Vacío si no se entienden.
pub fn questions(request: &PermissionRequest) -> Vec<Question> {
    if request.tool != "AskUserQuestion" {
        return Vec::new();
    }
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    list(&request.input["questions"])
        .iter()
        .map(|question| Question {
            text: text_of(&question["question"]),
            multiple: question["multiSelect"] == true,
            options: list(&question["options"])
                .iter()
                .map(|option| (text_of(&option["label"]), text_of(&option["description"])))
                .collect(),
        })
        .filter(|question| !question.text.is_empty() && !question.options.is_empty())
        .collect()
}

/// Contesta las preguntas; cada respuesta va con el texto de su pregunta.
pub fn question_response(request: &PermissionRequest, answers: &[(String, String)]) -> Value {
    let mut input = request.input.clone();
    input["answers"] = answers.iter().map(|(question, answer)| (question.clone(), json!(answer))).collect();
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request.request_id,
            "response": { "behavior": "allow", "updatedInput": input }
        }
    })
}

pub fn permission_response(request: &PermissionRequest, allow: bool) -> Value {
    if let Some(call) = &request.call {
        return app_tools::move_response(&request.request_id, call, allow);
    }
    let body = if allow {
        json!({ "behavior": "allow", "updatedInput": request.input })
    } else {
        json!({ "behavior": "deny", "message": "El usuario ha rechazado esta acción." })
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request.request_id, "response": body }
    })
}

pub fn unsupported_response(request_id: &str, subtype: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": format!("claulite no admite «{subtype}»")
        }
    })
}

/// Texto completo de lo que se va a aprobar. No recorta ni omite ningún campo: decidir sobre
/// una versión abreviada sería inseguro.
pub fn permission_detail(input: &Value) -> String {
    let Some(fields) = input.as_object() else {
        return input.to_string();
    };
    fields
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) if text.contains('\n') => format!("{key}:\n{}", visible(text)),
            Value::String(text) => format!("{key}: {}", visible(text)),
            other => format!("{key}: {}", visible(&serde_json::to_string_pretty(other).unwrap_or_default())),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Hace visibles los caracteres de control y de dirección del texto, que podrían disfrazar un comando.
pub fn visible(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c.to_string(),
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' => {
                format!("⟨U+{:04X}⟩", c as u32)
            }
            c if c.is_control() => format!("⟨U+{:04X}⟩", c as u32),
            c => c.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_streamed_text() {
        let line = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Ho"}},"parent_tool_use_id":null}"#;
        assert_eq!(parse_line(line), [Event::TextDelta("Ho".into())]);
    }

    #[test]
    fn tells_what_is_being_generated() {
        let start = |block: Value| {
            let event = json!({ "type": "content_block_start", "index": 0, "content_block": block });
            parse_line(&json!({ "type": "stream_event", "event": event }).to_string())
        };
        assert_eq!(start(json!({ "type": "thinking", "thinking": "" })), [Event::Stage(Stage::Thinking)]);
        assert_eq!(start(json!({ "type": "text", "text": "" })), [Event::Stage(Stage::Writing)]);
        let tool = Event::Stage(Stage::Preparing("Write".into()));
        assert_eq!(start(json!({ "type": "tool_use", "name": "Write", "input": {} })), [tool]);
        assert!(start(json!({ "type": "otro" })).is_empty());
    }

    #[test]
    fn ignores_subagent_text_noise_and_broken_lines() {
        let line = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}},"parent_tool_use_id":"toolu_1"}"#;
        assert!(parse_line(line).is_empty());
        assert!(parse_line(r#"{"type":"rate_limit_event"}"#).is_empty());
        assert!(parse_line("no es json").is_empty());
    }

    #[test]
    fn permission_round_trip_keeps_the_input() {
        let line = r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt","content":"hola"}}}"#;
        let events = parse_line(line);
        let [Event::Permission(request)] = events.as_slice() else {
            panic!("se esperaba un permiso: {events:?}");
        };
        let allowed = permission_response(request, true);
        assert_eq!(allowed["response"]["request_id"], "r1");
        assert_eq!(allowed["response"]["response"]["behavior"], "allow");
        assert_eq!(allowed["response"]["response"]["updatedInput"]["content"], "hola");
        let denied = permission_response(request, false);
        assert_eq!(denied["response"]["response"]["behavior"], "deny");
        assert!(denied["response"]["response"].get("updatedInput").is_none());
    }

    #[test]
    fn tells_its_own_tools_from_other_servers() {
        let request = |server| {
            json!({ "type": "control_request", "request_id": "r", "request": {
                "subtype": "mcp_message", "server_name": server, "message": { "method": "ping" } } })
            .to_string()
        };
        let own = Event::AppTool { request_id: "r".into(), message: json!({ "method": "ping" }) };
        assert_eq!(parse_line(&request(app_tools::SERVER)), [own]);
        assert!(matches!(parse_line(&request("otro")).as_slice(), [Event::UnsupportedRequest { .. }]));
        assert_eq!(query(1, &Query::Start)["request"]["sdkMcpServers"], json!([app_tools::SERVER]));
    }

    #[test]
    fn unknown_control_requests_get_an_answer() {
        let line = r#"{"type":"control_request","request_id":"r2","request":{"subtype":"elicitation"}}"#;
        assert_eq!(
            parse_line(line),
            [Event::UnsupportedRequest { request_id: "r2".into(), subtype: "elicitation".into() }]
        );
        assert_eq!(unsupported_response("r2", "elicitation")["response"]["subtype"], "error");
    }

    #[test]
    fn tells_usage_from_other_answers() {
        let id = query(1, &Query::Usage)["request_id"].as_str().unwrap().to_string();
        let answer = json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": id,
            "response": { "rate_limits": { "five_hour": { "utilization": 5 } } },
        }});
        assert!(matches!(parse_line(&answer.to_string()).as_slice(), [Event::Usage(Some(_))]));
        let error =
            json!({ "type": "control_response", "response": { "subtype": "error", "request_id": id } });
        assert_eq!(parse_line(&error.to_string()), [Event::Usage(None)]);
        let other =
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"interrupt-1"}}"#;
        assert!(parse_line(other).is_empty());
    }

    #[test]
    fn reports_mode_changes_and_rejections() {
        let status = r#"{"type":"system","subtype":"status","status":null,"permissionMode":"plan"}"#;
        assert_eq!(parse_line(status), [Event::Mode("plan".into())]);
        assert!(parse_line(r#"{"type":"system","subtype":"status","status":"compacting"}"#).is_empty());
        let id = query(4, &Query::SetMode("auto".into()))["request_id"].clone();
        let error = json!({ "type": "control_response", "response": {
            "subtype": "error", "request_id": id, "error": "no disponible",
        }});
        assert_eq!(parse_line(&error.to_string()), [Event::ChangeRejected("no disponible".into())]);
    }

    #[test]
    fn answers_questions_by_their_text() {
        let request = PermissionRequest {
            request_id: "q".into(),
            tool: "AskUserQuestion".into(),
            input: json!({ "questions": [{ "question": "¿Cuál?", "options": [
                { "label": "A", "description": "una" }, { "label": "B" },
            ]}]}),
            call: None,
        };
        let asked = questions(&request);
        assert_eq!((asked.len(), asked[0].options.len(), asked[0].multiple), (1, 2, false));
        let answer = question_response(&request, &[("¿Cuál?".into(), "A".into())]);
        let input = &answer["response"]["response"]["updatedInput"];
        assert_eq!(input["answers"]["¿Cuál?"], "A");
        assert!(input["questions"].is_array());
        assert!(questions(&PermissionRequest { tool: "Bash".into(), ..request }).is_empty());
    }

    #[test]
    fn sends_pictures_before_the_text() {
        assert_eq!(user_message("hola", &[])["message"]["content"], "hola");
        let pdf = Picture { mime: "application/pdf".into(), bytes: b"hola".to_vec() };
        let message = user_message("mira", &[pdf]);
        let content = &message["message"]["content"];
        assert_eq!(
            (&content[0]["type"], &content[0]["source"]["data"]),
            (&json!("document"), &json!("aG9sYQ=="))
        );
        assert_eq!(content[1]["text"], "mira");
    }

    #[test]
    fn reports_failed_turns() {
        // Claude Code marca así una sesión caducada: `success` con `is_error`.
        let line =
            r#"{"type":"result","subtype":"success","is_error":true,"result":"Failed to authenticate"}"#;
        assert_eq!(parse_line(line), [Event::TurnEnded { error: Some("Failed to authenticate".into()) }]);
        let ok = r#"{"type":"result","subtype":"success","is_error":false,"result":"hola"}"#;
        assert_eq!(parse_line(ok), [Event::TurnEnded { error: None }]);
    }

    #[test]
    fn permission_detail_shows_everything() {
        let long = "x".repeat(5000);
        let detail = permission_detail(&json!({ "command": long, "timeout": 5, "note": "a\u{202E}b\u{1b}" }));
        assert!(detail.contains(&long));
        assert!(detail.contains("timeout: 5"));
        assert!(detail.contains("a⟨U+202E⟩b⟨U+001B⟩"));
    }
}
