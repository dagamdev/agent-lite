//! Datos que Claude Code da sobre sí mismo: modelos, comandos, ajustes en uso y contexto ocupado.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    /// Lo que se envía para elegirlo.
    pub value: String,
    /// Nombre completo del modelo, el mismo que aparece en los ajustes en uso.
    pub resolved: String,
    pub name: String,
    pub description: String,
    /// Claude Code lo aparta en «Más modelos».
    pub secondary: bool,
    /// Vacío si no admite esfuerzo.
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Info {
    /// Plan de la cuenta, como «Pro». Nada si se usa una clave de API.
    pub plan: Option<String>,
    pub models: Vec<Model>,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Applied {
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartKind {
    Used,
    /// Reservado para compactar la conversación.
    Buffer,
    Free,
    /// Se carga solo cuando hace falta: no ocupa espacio.
    Deferred,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextPart {
    pub kind: PartKind,
    pub id: String,
    pub name: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextUsage {
    pub used: u64,
    pub limit: u64,
    /// De mayor a menor dentro de cada clase.
    pub parts: Vec<ContextPart>,
}

impl ContextUsage {
    pub fn percent(&self) -> f32 {
        if self.limit == 0 { 0. } else { (self.used as f32 / self.limit as f32 * 100.).min(100.) }
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn parse_info(response: &Value) -> Info {
    let plan = response["account"]["subscriptionType"].as_str();
    Info {
        plan: plan.map(|plan| plan.trim_start_matches("Claude ").to_string()),
        models: list(&response["models"])
            .map(|model| Model {
                value: text(&model["value"]),
                resolved: text(&model["resolvedModel"]),
                name: text(&model["displayName"]),
                description: text(&model["description"]),
                secondary: model["overflow"] == true,
                efforts: list(&model["supportedEffortLevels"]).map(text).collect(),
            })
            .filter(|model| !model.value.is_empty())
            .collect(),
        commands: list(&response["commands"])
            .map(|command| Command {
                name: text(&command["name"]),
                description: text(&command["description"]),
            })
            // Los que empiezan así son internos.
            .filter(|command| !command.name.is_empty() && !command.name.starts_with("__"))
            .collect(),
    }
}

pub fn parse_applied(response: &Value) -> Option<Applied> {
    let applied = &response["applied"];
    let model = applied["model"].as_str()?.to_string();
    Some(Applied { model, effort: applied["effort"].as_str().map(str::to_string) })
}

pub fn parse_context(response: &Value) -> Option<ContextUsage> {
    let mut parts: Vec<_> = list(&response["categories"])
        .filter_map(|part| {
            let kind = match part["kind"].as_str()? {
                "used" => PartKind::Used,
                "buffer" => PartKind::Buffer,
                "free" => PartKind::Free,
                "deferred" => PartKind::Deferred,
                _ => return None,
            };
            let tokens = part["tokens"].as_u64().unwrap_or(0);
            Some(ContextPart { kind, id: text(&part["id"]), name: text(&part["name"]), tokens })
        })
        .collect();
    parts.sort_by_key(|part| (part.kind as u8, std::cmp::Reverse(part.tokens)));
    Some(ContextUsage {
        used: response["totalTokens"].as_u64()?,
        limit: response["maxTokens"].as_u64()?,
        parts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_models_and_hides_internal_commands() {
        let info = parse_info(&json!({
            "account": { "subscriptionType": "Claude Pro" },
            "models": [
                { "value": "opus", "resolvedModel": "claude-opus", "displayName": "Opus",
                  "supportedEffortLevels": ["low", "high"] },
                { "value": "haiku", "displayName": "Haiku", "overflow": true },
            ],
            "commands": [{ "name": "compact", "description": "x" }, { "name": "__internal" }],
        }));
        assert_eq!(info.plan.as_deref(), Some("Pro"));
        assert_eq!(info.models[0].efforts, ["low", "high"]);
        assert!(info.models[1].efforts.is_empty());
        assert_eq!((info.models[0].secondary, info.models[1].secondary), (false, true));
        assert_eq!(info.commands.len(), 1);
        assert_eq!(parse_info(&Value::Null), Info::default());
    }

    #[test]
    fn reads_the_context_from_most_to_least() {
        let context = parse_context(&json!({ "totalTokens": 250, "maxTokens": 1000, "categories": [
            { "id": "free_space", "name": "Free", "tokens": 750, "kind": "free" },
            { "id": "skills", "name": "Skills", "tokens": 50, "kind": "used" },
            { "id": "messages", "name": "Messages", "tokens": 200, "kind": "used" },
        ]}))
        .unwrap();
        let ids: Vec<_> = context.parts.iter().map(|part| part.id.as_str()).collect();
        assert_eq!((context.percent(), ids), (25., vec!["messages", "skills", "free_space"]));
        assert_eq!(parse_context(&Value::Null), None);
    }
}
