//! Lista de pasos que Claude mantiene mientras trabaja en un encargo.
//!
//! Tiene el mismo formato que la de la app de Claude, así que también se ven las de sus chats.

use serde_json::Value;

pub const TOOL: &str = "update_plan";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StepState {
    Pending,
    Active,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub text: String,
    pub state: StepState,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plan {
    /// Qué se va a hacer, en una frase. Puede faltar.
    pub intro: String,
    pub steps: Vec<Step>,
}

/// La herramienta de esta aplicación o la de la app de Claude.
pub fn is_update(tool: &str) -> bool {
    tool.starts_with("mcp__") && tool.rsplit("__").next() == Some(TOOL)
}

/// Aplica una llamada a la herramienta. Lo que no se entiende deja el plan como estaba.
pub fn apply(plan: &mut Option<Plan>, input: &Value) {
    if let Some(items) = input["items"].as_array() {
        let steps: Vec<_> = items.iter().filter_map(read_step).collect();
        if !steps.is_empty() {
            let intro = input["intro"].as_str().map(|intro| intro.trim().to_string());
            // Al cambiar los pasos a mitad del encargo no siempre se repite la frase.
            let previous = plan.take().map(|plan| plan.intro).unwrap_or_default();
            *plan = Some(Plan { intro: intro.unwrap_or(previous), steps });
        }
    }
    let Some(plan) = plan else { return };
    for number in input["done"].as_array().into_iter().flatten() {
        plan.set(number, StepState::Done);
    }
    if input["advance"] == true {
        plan.advance();
    }
    if input["start"].is_u64() {
        // Solo hay un paso en curso. El de antes no se da por hecho si Claude no lo ha dicho.
        for step in plan.steps.iter_mut().filter(|step| step.state == StepState::Active) {
            step.state = StepState::Pending;
        }
        plan.set(&input["start"], StepState::Active);
    }
}

fn read_step(item: &Value) -> Option<Step> {
    let text = item["content"].as_str()?.trim();
    let state = match item["status"].as_str() {
        Some("completed") => StepState::Done,
        Some("in_progress") => StepState::Active,
        _ => StepState::Pending,
    };
    (!text.is_empty()).then(|| Step { text: text.to_string(), state })
}

impl Plan {
    /// Los pasos se numeran desde 1.
    fn set(&mut self, number: &Value, state: StepState) {
        let index = number.as_u64().and_then(|number| usize::try_from(number).ok()?.checked_sub(1));
        if let Some(step) = index.and_then(|index| self.steps.get_mut(index)) {
            step.state = state;
        }
    }

    fn advance(&mut self) {
        self.finish();
        if let Some(next) = self.steps.iter_mut().find(|step| step.state == StepState::Pending) {
            next.state = StepState::Active;
        }
    }

    /// Da por hecho el paso en curso: Claude deja así el último cuando termina la respuesta.
    pub fn finish(&mut self) {
        for step in self.steps.iter_mut().filter(|step| step.state == StepState::Active) {
            step.state = StepState::Done;
        }
    }

    pub fn summary(&self) -> String {
        let done = self.steps.iter().filter(|step| step.state == StepState::Done).count();
        match (done, self.steps.len()) {
            (1, 1) => "Completó un paso".into(),
            (done, total) if done == total => format!("Completó {total} pasos"),
            (done, total) => format!("Completó {done} de {total} pasos"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start() -> Option<Plan> {
        let mut plan = None;
        let items = [("Mirar", "in_progress"), ("Cambiar", "pending"), ("Probar", "pending")]
            .map(|(content, status)| json!({ "content": content, "status": status }));
        apply(&mut plan, &json!({ "intro": "Voy a ello.", "items": items, "scope": "first_task" }));
        plan
    }

    fn states(plan: &Option<Plan>) -> String {
        let letter = |step: &Step| match step.state {
            StepState::Pending => '-',
            StepState::Active => '>',
            StepState::Done => 'x',
        };
        plan.as_ref().unwrap().steps.iter().map(letter).collect()
    }

    #[test]
    fn follows_the_steps_until_the_end() {
        let mut plan = start();
        assert_eq!(states(&plan), ">--");
        apply(&mut plan, &json!({ "advance": true }));
        assert_eq!(states(&plan), "x>-");
        apply(&mut plan, &json!({ "done": [2], "start": 3 }));
        assert_eq!(states(&plan), "xx>");
        plan.as_mut().unwrap().finish();
        assert_eq!(plan.unwrap().summary(), "Completó 3 pasos");
    }

    #[test]
    fn can_jump_between_steps_and_change_the_plan() {
        let mut plan = start();
        apply(&mut plan, &json!({ "start": 3 }));
        assert_eq!(states(&plan), "-->");
        apply(&mut plan, &json!({ "items": [{ "content": "Otra cosa", "status": "completed" }] }));
        let plan = plan.unwrap();
        assert_eq!((plan.intro.as_str(), plan.steps.len()), ("Voy a ello.", 1));
    }

    #[test]
    fn ignores_what_it_does_not_understand() {
        let mut plan = None;
        apply(&mut plan, &json!({ "advance": true }));
        apply(&mut plan, &json!({ "items": [{ "status": "pending" }, 3] }));
        assert_eq!(plan, None);
        let mut plan = start();
        for input in [json!({ "done": [0, 9, "x"] }), json!({ "start": "2" }), json!({}), json!(null)] {
            apply(&mut plan, &input);
            assert_eq!(states(&plan), ">--", "{input}");
        }
    }

    #[test]
    fn recognizes_both_tools() {
        assert!(is_update("mcp__agent-lite__update_plan") && is_update("mcp__ccd_turn__update_plan"));
        assert!(!is_update("update_plan") && !is_update("mcp__docs__read"));
    }
}
