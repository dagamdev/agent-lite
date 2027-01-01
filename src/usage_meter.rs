//! Pie de la barra lateral: la cuenta y un anillo con el uso del plan, que se detalla al pulsarlo.

use agent_lite_core::usage::{Limit, Usage};
use gpui_kit::{
    component::{
        Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        popover::Popover,
        progress::ProgressCircle,
        v_flex,
    },
    *,
};

use crate::{chat::Chat, palette};

/// Porcentajes a partir de los que cambia el color, los mismos que usa Claude.
const WARNING: f32 = 75.;
const CRITICAL: f32 = 90.;

pub struct Account {
    pub name: Option<SharedString>,
    pub plan: Option<SharedString>,
    /// Vacío mientras no se sabe; `loading` distingue la primera consulta de un fallo.
    pub usage: Option<Usage>,
    pub loading: bool,
}

/// Relleno y fondo de la barra.
fn colors(percent: f32) -> (u32, u32) {
    match percent {
        percent if percent >= CRITICAL => (palette::METER_CRITICAL, palette::METER_CRITICAL_TRACK),
        percent if percent >= WARNING => (palette::METER_WARNING, palette::METER_WARNING_TRACK),
        _ => (palette::METER, palette::METER_TRACK),
    }
}

fn limits(usage: Option<&Usage>) -> Vec<(&'static str, &Limit)> {
    usage
        .into_iter()
        .flat_map(|usage| [("Límite de 5 horas", &usage.five_hour), ("Semanal", &usage.week)])
        .filter_map(|(name, limit)| Some((name, limit.as_ref()?)))
        .collect()
}

/// «Se restablece a las 19:00» o «Se restablece el mié 08:00».
fn reset_text(limit: &Limit) -> Option<String> {
    let label = limit.reset_label()?;
    Some(if label.contains(' ') {
        format!("Se restablece el {label}")
    } else {
        format!("Se restablece a las {label}")
    })
}

pub fn render(account: Account, cx: &mut Context<Chat>) -> impl IntoElement + use<> {
    let limits = limits(account.usage.as_ref());
    // El anillo muestra el límite más apurado, que es el que va a frenar antes.
    let highest = limits.iter().map(|(_, limit)| limit.percent).fold(0., f32::max);
    let hint = match (limits.first(), account.loading) {
        (Some((_, limit)), _) => {
            let reset = reset_text(limit).map(|reset| format!("\n{reset}")).unwrap_or_default();
            format!("{:.0} % del límite de 5 horas{reset}", limit.percent)
        }
        (None, true) => "Consultando el uso…".into(),
        (None, false) => "Uso no disponible".into(),
    };
    let name = account.name.clone().unwrap_or_else(|| "Claude Code".into());
    let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    let plan = account.plan.clone();
    let chat = cx.entity().downgrade();
    let ring =
        Button::new("usage-button").ghost().small().tooltip(hint).child(
            ProgressCircle::new("usage-ring").value(highest).color(rgb(colors(highest).0)).size(px(16.)),
        );
    h_flex()
        .h(px(44.))
        .flex_shrink_0()
        .pl_4()
        .pr_2()
        .gap_2()
        .border_t_1()
        .border_color(rgb(palette::BORDER))
        .child(
            h_flex()
                .size(px(20.))
                .flex_shrink_0()
                .justify_center()
                .rounded_full()
                .bg(rgb(palette::ACCENT))
                .text_color(rgb(palette::ON_ACCENT))
                .text_size(px(11.))
                .child(initial),
        )
        .child(div().min_w_0().truncate().child(name))
        .children(
            plan.clone().map(|plan| {
                div().text_size(px(13.)).text_color(rgb(palette::MUTED)).child(format!("· {plan}"))
            }),
        )
        .child(div().flex_1())
        .child(Popover::new("usage").anchor(Anchor::BottomLeft).trigger(ring).content(move |_, _, _| {
            let limits = self::limits(account.usage.as_ref());
            let title = match &plan {
                Some(plan) => format!("Límites de uso del plan · {plan}"),
                None => "Límites de uso del plan".into(),
            };
            let refresh = chat.clone();
            v_flex()
                .w(px(400.))
                .gap_3()
                .text_size(px(13.))
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().text_color(rgb(palette::MUTED)).child(title))
                        .child(
                            Button::new("refresh-usage")
                                .ghost()
                                .xsmall()
                                .label(if account.loading { "Consultando…" } else { "Actualizar" })
                                .on_click(move |_, _, cx| {
                                    let _ = refresh.update(cx, |chat, cx| chat.refresh_usage(cx));
                                }),
                        ),
                )
                .children(limits.is_empty().then(|| {
                    div().text_color(rgb(palette::MUTED)).child(if account.loading {
                        "Consultando el uso…"
                    } else {
                        "No disponible. Las claves de API no tienen límites de plan."
                    })
                }))
                .children(limits.iter().map(|(name, limit)| meter(name, limit)))
        }))
}

fn meter(name: &'static str, limit: &Limit) -> impl IntoElement + use<> {
    let (fill, track) = colors(limit.percent);
    v_flex()
        .gap(px(6.))
        .child(
            h_flex()
                .gap_2()
                .child(name)
                .child(div().flex_1())
                .children(reset_text(limit).map(|text| div().text_color(rgb(palette::MUTED)).child(text)))
                .child(format!("{:.0} %", limit.percent)),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(rgb(track))
                .child(div().h_full().rounded_full().bg(rgb(fill)).w(relative(limit.percent / 100.))),
        )
}
