//! Pie de la barra lateral: uso del plan en las últimas 5 horas y en la semana.

use agent_lite_core::usage::{Limit, Usage};
use gpui_kit::{
    component::{h_flex, tooltip::Tooltip, v_flex},
    prelude::FluentBuilder as _,
    *,
};

use crate::{chat::Chat, palette};

/// Porcentajes a partir de los que cambia el color, los mismos que usa Claude.
const WARNING: f32 = 75.;
const CRITICAL: f32 = 90.;

/// `usage` está vacío mientras no se sabe; `loading` distingue la primera consulta de un fallo.
pub fn render(usage: Option<&Usage>, loading: bool, cx: &mut Context<Chat>) -> impl IntoElement + use<> {
    let limits: Vec<_> = usage
        .into_iter()
        .flat_map(|usage| [("5 horas", &usage.five_hour), ("Semana", &usage.week)])
        .filter_map(|(name, limit)| Some((name, limit.as_ref()?)))
        .collect();
    let label = limits.iter().map(|(name, limit)| describe(name, limit)).collect::<Vec<_>>().join("\n");
    let hint: SharedString = match (label.is_empty(), loading) {
        (_, true) => "Consultando el uso…".into(),
        (true, false) => "Pulsa para volver a intentarlo".into(),
        (false, false) => format!("{label}\nPulsa para actualizar").into(),
    };

    div().p_2().flex_shrink_0().border_t_1().border_color(rgb(palette::BORDER)).child(
        v_flex()
            .id("usage")
            .role(Role::Button)
            .aria_label(format!("Uso del plan. {hint}"))
            .p_2()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(13.))
            .hover(|style| style.bg(rgb(palette::HOVER)))
            .when(limits.is_empty(), |area| {
                area.text_color(rgb(palette::MUTED)).child(if loading {
                    "Consultando el uso…"
                } else {
                    "Uso no disponible"
                })
            })
            .children(limits.iter().map(|(name, limit)| meter(name, limit)))
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .on_click(cx.listener(|chat, _, _, cx| chat.refresh_usage(cx))),
    )
}

fn describe(name: &str, limit: &Limit) -> String {
    let reset = limit.reset_label().map(|time| format!(", se restablece: {time}")).unwrap_or_default();
    format!("{name}: {:.0} %{reset}", limit.percent)
}

fn meter(name: &'static str, limit: &Limit) -> impl IntoElement + use<> {
    let (fill, track) = match limit.percent {
        percent if percent >= CRITICAL => (palette::METER_CRITICAL, palette::METER_CRITICAL_TRACK),
        percent if percent >= WARNING => (palette::METER_WARNING, palette::METER_WARNING_TRACK),
        _ => (palette::METER, palette::METER_TRACK),
    };
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .child(name)
                .child(div().flex_1())
                .children(
                    limit
                        .reset_label()
                        .map(|time| div().text_color(rgb(palette::MUTED)).child(format!("hasta {time}"))),
                )
                .child(div().child(format!("{:.0} %", limit.percent))),
        )
        .child(
            div().w_full().h(px(4.)).rounded_full().bg(rgb(track)).child(
                div()
                    .h_full()
                    .rounded_full()
                    .bg(rgb(fill))
                    .w(relative(limit.percent / 100.))
                    // Que un uso muy bajo no parezca cero.
                    .when(limit.percent > 0., |bar| bar.min_w(px(4.))),
            ),
        )
}
