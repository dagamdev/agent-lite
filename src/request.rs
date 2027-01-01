//! Lo que Claude deja en espera de una respuesta: permisos, planes y preguntas.

use agent_lite_core::{
    app_tools,
    protocol::{self, PermissionRequest, Question},
};
use gpui_kit::{
    component::{Icon, Sizable as _, button::ButtonVariants as _, h_flex, v_flex},
    prelude::FluentBuilder as _,
    *,
};
use serde_json::Value;
use std::path::Path;

use crate::{
    chat::Chat,
    icons::{ButtonExt as _, IconName, button},
    palette, transcript,
};

/// Opciones marcadas de cada pregunta de la petición actual.
pub type Answers = Vec<Vec<usize>>;

fn card() -> Div {
    v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded_xl()
        .bg(rgb(palette::SIDEBAR))
        .border_1()
        .border_color(rgb(palette::ACCENT))
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).text_color(rgb(palette::MUTED)).child(text.into())
}

/// Texto sin formato y completo, con desplazamiento si no cabe.
fn detail(id: String, text: String) -> impl IntoElement {
    div()
        .id(SharedString::from(id))
        .max_h(px(260.))
        .p_2()
        .rounded_md()
        .bg(rgb(palette::BACKGROUND))
        .font_family(palette::MONO)
        .text_size(px(13.))
        .overflow_y_scroll()
        .child(SharedString::from(text))
}

pub fn render(
    request: &PermissionRequest,
    waiting: usize,
    answers: &Answers,
    cx: &mut Context<Chat>,
) -> AnyElement {
    let questions = protocol::questions(request);
    if !questions.is_empty() {
        return render_questions(&questions, answers, cx).into_any_element();
    }
    if let Some(folder) = app_tools::requested_folder(request) {
        return render_move(request, &folder, waiting, cx).into_any_element();
    }
    // El plan se lee mejor con formato; todo lo demás que traiga la petición se muestra tal cual.
    let plan = request.input["plan"].as_str().filter(|_| request.tool == "ExitPlanMode");
    let (title, deny, allow) = match plan {
        Some(_) => ("Claude propone un plan".to_string(), "Seguir planeando", "Aprobar el plan"),
        None => (format!("Claude quiere usar {}", request.tool), "Rechazar", "Permitir una vez"),
    };
    let rest = match (plan, &request.input) {
        (Some(_), Value::Object(fields)) => {
            let rest: serde_json::Map<_, _> = fields
                .iter()
                .filter(|(key, _)| *key != "plan")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (!rest.is_empty()).then(|| protocol::permission_detail(&Value::Object(rest)))
        }
        (_, input) => Some(protocol::permission_detail(input)),
    };
    card()
        .child(header(title, waiting))
        .children(plan.map(|plan| {
            div()
                .id(SharedString::from(format!("plan-{}", request.request_id)))
                .max_h(px(360.))
                .overflow_y_scroll()
                .child(transcript::markdown("plan-text", plan.to_string(), &cx.entity()))
        }))
        .children(rest.map(|text| detail(format!("detail-{}", request.request_id), text)))
        .child(decision(deny, allow, cx))
        .into_any_element()
}

fn header(title: impl Into<SharedString>, waiting: usize) -> Div {
    h_flex()
        .justify_between()
        .child(div().font_weight(FontWeight::BOLD).child(title.into()))
        .when(waiting > 0, |row| row.child(muted(format!("{waiting} más en espera"))))
}

fn decision(deny: &'static str, allow: &'static str, cx: &mut Context<Chat>) -> Div {
    h_flex()
        .gap_2()
        .justify_end()
        .child(
            button("deny")
                .outline()
                .label(deny)
                .on_click(cx.listener(|chat, _, window, cx| chat.decide(false, window, cx))),
        )
        .child(
            button("allow")
                .primary()
                .label(allow)
                .on_click(cx.listener(|chat, _, window, cx| chat.decide(true, window, cx))),
        )
}

/// Claude propone que el chat continúe en otra carpeta.
fn render_move(
    request: &PermissionRequest,
    folder: &Path,
    waiting: usize,
    cx: &mut Context<Chat>,
) -> impl IntoElement + use<> {
    card()
        .child(header("¿Mover este chat a otra carpeta?", waiting))
        .child(detail(
            format!("detail-{}", request.request_id),
            protocol::visible(&folder.display().to_string()),
        ))
        .child(muted(
            "Al acabar esta respuesta, el chat continuará ahí, con las instrucciones, la configuración de Claude \
             Code y la rama de esa carpeta. Los archivos de la carpeta actual se quedan donde están.",
        ))
        .child(decision("Seguir aquí", "Mover", cx))
}

fn render_questions(questions: &[Question], answers: &Answers, cx: &mut Context<Chat>) -> Div {
    // Con una sola pregunta de respuesta única basta un clic; si no, se marcan y se envían juntas.
    let direct = matches!(questions, [question] if !question.multiple);
    let complete =
        questions.iter().enumerate().all(|(index, _)| answers.get(index).is_some_and(|a| !a.is_empty()));
    let blocks: Vec<_> = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let marked = answers.get(index).cloned().unwrap_or_default();
            let options = question.options.iter().enumerate().map(|(number, (label, description))| {
                let selected = marked.contains(&number);
                h_flex()
                    .id(SharedString::from(format!("option-{index}-{number}")))
                    .role(Role::Button)
                    .w_full()
                    .items_start()
                    .p_2()
                    .gap_3()
                    .rounded_lg()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(rgb(palette::SURFACE)))
                    .hover(|style| style.bg(rgb(palette::SURFACE)))
                    .child(
                        h_flex()
                            .size(px(24.))
                            .flex_shrink_0()
                            .justify_center()
                            .rounded_md()
                            .bg(rgb(if selected { palette::ACCENT } else { palette::SURFACE }))
                            .text_color(rgb(if selected { palette::ON_ACCENT } else { palette::MUTED }))
                            .text_size(px(12.))
                            .map(|mark| {
                                if selected {
                                    mark.child(Icon::new(IconName::Check).xsmall())
                                } else {
                                    mark.child(char::from(b'A' + number as u8 % 26).to_string())
                                }
                            }),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(label.clone())
                            .when(!description.is_empty(), |text| text.child(muted(description.clone()))),
                    )
                    .on_click(
                        cx.listener(move |chat, _, window, cx| chat.pick_option(index, number, window, cx)),
                    )
            });
            let options: Vec<_> = options.collect();
            v_flex()
                .gap_1()
                .child(div().px_2().font_weight(FontWeight::SEMIBOLD).child(question.text.clone()))
                .when(question.multiple, |block| block.child(muted("Puedes elegir varias").px_2()))
                .children(options)
        })
        .collect();
    card()
        .max_h(px(460.))
        .child(v_flex().id("questions").min_h_0().gap_3().overflow_y_scroll().children(blocks))
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(muted("O escribe tu respuesta abajo").px_2().flex_1())
                .child(
                    button("skip")
                        .outline()
                        .label("Omitir")
                        .on_click(cx.listener(|chat, _, window, cx| chat.decide(false, window, cx))),
                )
                .when(!direct, |row| {
                    row.child(
                        button("answer")
                            .primary()
                            .label("Responder")
                            .enabled(complete)
                            .on_click(cx.listener(|chat, _, window, cx| chat.send_answers(window, cx))),
                    )
                }),
        )
}
