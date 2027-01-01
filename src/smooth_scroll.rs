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

use claulite_core::glide::{FrameClock, Glide};
use gpui_kit::*;

/// Píxeles por línea de la rueda. Windows envía tres líneas por muesca: 100 píxeles, como en un navegador.
const LINE: Pixels = px(100. / 3.);
/// Tras una pausa no se recupera el tiempo perdido de golpe.
const MAX_FRAME: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Motion {
    x: Glide,
    y: Glide,
    clock: FrameClock,
    /// Lo que dura un refresco de la pantalla, si se sabe. Se consulta al empezar a moverse.
    refresh: Option<Duration>,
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
        motion.x.add(delta.x.into());
        motion.y.add(delta.y.into());
        if motion.last_step.is_none() {
            motion.last_step = Some(Instant::now());
            motion.clock = FrameClock::default();
            motion.refresh = refresh_interval();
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
            let seconds = match motion.refresh {
                Some(refresh) => motion.clock.tick(elapsed.as_secs_f32(), refresh.as_secs_f32()),
                None => elapsed.as_secs_f32(),
            };
            let scale = window.scale_factor();
            let delta = point(px(motion.x.advance(seconds, scale)), px(motion.y.advance(seconds, scale)));
            motion.last_step = (motion.x.is_moving() || motion.y.is_moving()).then_some(now);
            delta
        };
        // El préstamo ya ha terminado: el evento vuelve a pasar por `layer`.
        if delta != Point::default() {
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
        }
        if self.0.borrow().last_step.is_some() {
            self.schedule(window);
        }
    }
}

/// Lo que tarda Windows en componer cada imagen de la pantalla.
#[cfg(windows)]
fn refresh_interval() -> Option<Duration> {
    /// Principio de `DWM_TIMING_INFO`; el resto no se usa. La estructura va sin huecos.
    #[repr(C, packed)]
    struct TimingInfo {
        size: u32,
        refresh_numerator: u32,
        refresh_denominator: u32,
        rest: [u8; 280],
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetCompositionTimingInfo(window: *mut std::ffi::c_void, info: *mut TimingInfo) -> i32;
    }
    let mut info = TimingInfo {
        size: size_of::<TimingInfo>() as u32,
        refresh_numerator: 0,
        refresh_denominator: 0,
        rest: [0; 280],
    };
    // SAFETY: `info` tiene el tamaño que declara y Windows solo escribe dentro de él.
    let status = unsafe { DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut info) };
    let (numerator, denominator) = (info.refresh_numerator, info.refresh_denominator);
    let seconds = f64::from(denominator) / f64::from(numerator);
    // Un valor absurdo, como los que dan algunos equipos sin pantalla, es peor que medir el tiempo.
    (status == 0 && (0.002..0.05).contains(&seconds)).then(|| Duration::from_secs_f64(seconds))
}

#[cfg(not(windows))]
fn refresh_interval() -> Option<Duration> {
    None
}
