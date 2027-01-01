//! Desplazamiento fluido con la rueda del ratón.
//!
//! La rueda avanza a saltos de varias líneas. Aquí se retiene cada salto y se reparte en pasos de
//! píxeles, uno por fotograma, que se reenvían como si vinieran de un panel táctil. Así vale para todo
//! lo que se desplaza en la ventana y cada lista conserva sus límites y su seguimiento del final.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::*;

/// Píxeles por línea de la rueda. Windows envía tres líneas por muesca.
const LINE: Pixels = px(24.);
/// Cuanto mayor, más larga es la frenada: en este tiempo se recorre el 63 % de lo que falta.
const EASING: Duration = Duration::from_millis(60);
/// Tras una pausa no se recupera el tiempo perdido de golpe.
const MAX_FRAME: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Motion {
    /// Lo que falta por recorrer.
    pending: Point<Pixels>,
    /// Último paso dado, o nada si está parado.
    last_step: Option<Instant>,
}

#[derive(Clone, Default)]
pub struct SmoothScroll(Rc<RefCell<Motion>>);

impl SmoothScroll {
    /// Elemento invisible que capta la rueda. Debe ser el primer hijo de la ventana para recibirla
    /// antes que las listas.
    pub fn layer(&self) -> impl IntoElement + use<> {
        let scroll = self.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    // Los paneles táctiles ya envían píxeles y pasan sin cambios, igual que los pasos
                    // que se reenvían desde aquí.
                    if phase != DispatchPhase::Capture || event.delta.precise() || cx.reduce_motion() {
                        return;
                    }
                    cx.stop_propagation();
                    scroll.add(event.delta.pixel_delta(LINE), window);
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn add(&self, delta: Point<Pixels>, window: &mut Window) {
        let mut motion = self.0.borrow_mut();
        motion.pending = point(accumulate(motion.pending.x, delta.x), accumulate(motion.pending.y, delta.y));
        if motion.last_step.is_none() {
            motion.last_step = Some(Instant::now());
            drop(motion);
            self.schedule(window);
        }
    }

    fn schedule(&self, window: &mut Window) {
        let scroll = self.clone();
        window.on_next_frame(move |window, cx| scroll.step(window, cx));
    }

    fn step(&self, window: &mut Window, cx: &mut App) {
        let delta = {
            let mut motion = self.0.borrow_mut();
            let now = Instant::now();
            let elapsed = motion.last_step.map_or(Duration::ZERO, |last| now - last).min(MAX_FRAME);
            let progress = 1. - (-elapsed.as_secs_f32() / EASING.as_secs_f32()).exp();
            let delta = point(portion(motion.pending.x, progress), portion(motion.pending.y, progress));
            motion.pending -= delta;
            let finished = motion.pending == Point::default();
            motion.last_step = (!finished).then_some(now);
            delta
        };
        // El préstamo ya ha terminado: el evento vuelve a pasar por `layer`.
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: window.mouse_position(),
                delta: ScrollDelta::Pixels(delta),
                modifiers: window.modifiers(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }),
            cx,
        );
        if self.0.borrow().last_step.is_some() {
            self.schedule(window);
        }
    }
}

/// Al cambiar de sentido se olvida lo pendiente, para que responda al momento.
fn accumulate(pending: Pixels, delta: Pixels) -> Pixels {
    if pending * f32::from(delta) < px(0.) { delta } else { pending + delta }
}

/// Parte de lo pendiente que toca en este fotograma: al menos un píxel, para no arrastrar el final.
fn portion(pending: Pixels, progress: f32) -> Pixels {
    let distance = f32::from(pending).abs();
    px((distance * progress).max(1.).min(distance).copysign(f32::from(pending)))
}
