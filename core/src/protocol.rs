//! Mensajes JSON (uno por línea) que se intercambian con `claude --print` en modo `stream-json`.

use serde_json::{Value, json};

use crate::usage::{self, Usage};

/// Distingue la respuesta sobre el uso de las demás respuestas de control.
const USAGE_PREFIX: &str = "usage-";

/// Petición de permiso que Claude Code deja en espera hasta que se responde.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Ready {
        model: String,
        session_id: String,
    },
    TextDelta(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        is_error: bool,
        text: String,
    },
    Permission(PermissionRequest),
    PermissionCancelled {
        request_id: String,
    },
    /// Petición de control que no sabemos atender: hay que contestarla para no bloquear a Claude.
    UnsupportedRequest {
        request_id: String,
        subtype: String,
    },
    /// Sin datos si la cuenta no tiene límites de plan o no se han podido consultar.
    Usage(Option<Usage>),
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

/// El contenido de un resultado puede ser un texto o una lista de bloques.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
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
        }],
        "stream_event" if !from_subagent => {
            let event = &message["event"];
            if event["type"] == "content_block_delta" && event["delta"]["type"] == "text_delta" {
                vec![Event::TextDelta(text_of(&event["delta"]["text"]))]
            } else {
                Vec::new()
            }
        }
        "assistant" if !from_subagent => blocks(&message, "tool_use")
            .map(|block| Event::ToolUse {
                id: text_of(&block["id"]),
                name: text_of(&block["name"]),
                input: block["input"].clone(),
            })
            .collect(),
        "user" if !from_subagent => blocks(&message, "tool_result")
            .map(|block| Event::ToolResult {
                id: text_of(&block["tool_use_id"]),
                is_error: block["is_error"].as_bool().unwrap_or(false),
                text: content_text(&block["content"]),
            })
            .collect(),
        "control_request" => {
            let request_id = text_of(&message["request_id"]);
            let request = &message["request"];
            if request["subtype"] == "can_use_tool" {
                vec![Event::Permission(PermissionRequest {
                    request_id,
                    tool: text_of(&request["tool_name"]),
                    input: request["input"].clone(),
                })]
            } else {
                vec![Event::UnsupportedRequest { request_id, subtype: text_of(&request["subtype"]) }]
            }
        }
        "control_cancel_request" => {
            vec![Event::PermissionCancelled { request_id: text_of(&message["request_id"]) }]
        }
        "control_response" => {
            let response = &message["response"];
            if response["request_id"].as_str().is_some_and(|id| id.starts_with(USAGE_PREFIX)) {
                vec![Event::Usage(usage::parse(&response["response"]))]
            } else {
                Vec::new()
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

pub fn user_message(text: &str) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": text } })
}

pub fn interrupt(request_id: &str) -> Value {
    json!({
        "type": "control_request",
        "request_id": request_id,
        "request": { "subtype": "interrupt" }
    })
}

/// Pide el uso del plan. No envía nada al modelo, así que no gasta límite.
pub fn usage_request(number: u64) -> Value {
    json!({
        "type": "control_request",
        "request_id": format!("{USAGE_PREFIX}{number}"),
        // Sin el análisis de los chats guardados, que es lento y aquí no se usa.
        "request": { "subtype": "get_usage", "skip_behaviors": true }
    })
}

pub fn permission_response(request: &PermissionRequest, allow: bool) -> Value {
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
            "error": format!("agent-lite no admite «{subtype}»")
        }
    })
}

/// Una línea para el historial: la herramienta y su dato principal.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let main = ["command", "file_path", "path", "pattern", "url", "query", "description"]
        .iter()
        .find_map(|key| input[*key].as_str());
    match main {
        Some(value) => {
            let line = value.lines().next().unwrap_or_default();
            let short: String = line.chars().take(120).collect();
            let more = if short.len() < value.trim_end().len() { "…" } else { "" };
            format!("{name}  {short}{more}")
        }
        None => name.to_string(),
    }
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
fn visible(text: &str) -> String {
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
        let id = usage_request(1)["request_id"].as_str().unwrap().to_string();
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

    #[test]
    fn summary_marks_hidden_lines() {
        assert_eq!(tool_summary("Bash", &json!({ "command": "ls\nrm x" })), "Bash  ls…");
        assert_eq!(tool_summary("Bash", &json!({ "command": "ls" })), "Bash  ls");
    }
}
