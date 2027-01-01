//! Animación de lo que Claude hace en este momento: los puntos y el brillo que recorre el texto.
//!
//! Va en una vista aparte, encima del chat, que se guarda en caché. Así cada paso de la animación dibuja solo los
//! puntos y una línea de texto, y no la ventana entera.

use std::{cell::RefCell, f32::consts::PI, rc::Rc, time::Duration, time::Instant};

use gpui_kit::*;

use crate::{chat::Chat, conversation::Mark, palette};

const FRAME: Duration = Duration::from_millis(33);
/// Lado del recuadro de los puntos.
pub const DOTS: f32 = 14.;
const DOT: f32 = 4.;
const DOT_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><circle cx="4" cy="4" r="3.6"/></svg>"#;
/// Segundos que tardan dos puntos opuestos en cambiarse el sitio.
const SWAP: f32 = 0.625;
/// Camino de un punto entre dos esquinas, a intervalos iguales. En vertical va antes y se pasa un poco; por eso los
/// cuatro se ponen en fila a mitad del cruce.
const VERTICAL: [f32; 11] = [0., 0.04, 0.11, 0.25, 0.51, 0.82, 1.04, 1.1, 1.05, 1.01, 1.];
const HORIZONTAL: [f32; 11] = [0., 0.02, 0.04, 0.11, 0.22, 0.37, 0.57, 0.77, 0.91, 0.98, 1.];
/// El brillo cruza el texto en `SWEEP` segundos y vuelve a salir cada `SHINE_PERIOD`.
const SHINE_PERIOD: f32 = 3.;
const SWEEP: f32 = 1.5;
/// Mitad del ancho del brillo, respecto al del texto.
const SHINE_WIDTH: f32 = 0.3;

type Area = (Bounds<Pixels>, ContentMask<Pixels>);

/// Dónde ha dibujado el chat el hueco de los puntos y el texto. Vacío si no están a la vista.
#[derive(Clone, Default)]
pub struct Placement(Rc<RefCell<Places>>);

#[derive(Default)]
struct Places {
    dots: Option<Area>,
    text: Option<(Area, SharedString)>,
}

impl Placement {
    /// El chat la llama antes de dibujarse: la línea puede haber desaparecido.
    pub fn clear(&self) {
        *self.0.borrow_mut() = Places::default();
    }

    /// Hueco en el que irán los puntos.
    pub fn dots(&self) -> impl IntoElement + use<> {
        let places = self.0.clone();
        canvas(
            move |bounds, window, _| places.borrow_mut().dots = Some((bounds, window.content_mask())),
            |_, _, _, _| {},
        )
        .flex_shrink_0()
        .size(px(DOTS))
    }

    /// El texto, sin brillo.
    pub fn text(&self, text: SharedString) -> impl IntoElement + use<> {
        let (places, shown) = (self.0.clone(), text.clone());
        div().relative().min_w_0().child(div().truncate().child(text)).child(
            canvas(
                move |bounds, window, _| {
                    places.borrow_mut().text = Some(((bounds, window.content_mask()), shown));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }
}

pub struct Live {
    placement: Placement,
    since: Instant,
    running: Option<Task<()>>,
}

impl Live {
    pub fn new(placement: Placement) -> Self {
        Self { placement, since: Instant::now(), running: None }
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        // Sin movimiento quedan los puntos quietos y el tiempo, que lo pone el chat.
        let moves = running && !cx.reduce_motion();
        if moves != self.running.is_some() {
            self.since = Instant::now();
            self.running = moves.then(|| {
                cx.spawn(async move |this, cx| {
                    while this.update(cx, |_, cx| cx.notify()).is_ok() {
                        cx.background_executor().timer(FRAME).await;
                    }
                })
            });
        }
        cx.notify();
    }
}

impl Render for Live {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (places, time) = (self.placement.0.clone(), self.since.elapsed().as_secs_f32());
        // El chat se coloca antes que esta vista, así que los sitios ya son los de este fotograma.
        canvas(
            move |_, window, cx| {
                let places = places.borrow();
                let text = places.text.as_ref().map(|((bounds, mask), text)| {
                    let mut shine =
                        shine(text, time, &window.text_style()).w(bounds.size.width).into_any_element();
                    window.with_content_mask(Some(*mask), |window| {
                        shine.prepaint_as_root(
                            bounds.origin,
                            bounds.size.map(AvailableSpace::Definite),
                            window,
                            cx,
                        );
                    });
                    (shine, *mask)
                });
                (places.dots, text)
            },
            move |_, (dots, text), window, cx| {
                if let Some((mut text, mask)) = text {
                    window.with_content_mask(Some(mask), |window| text.paint(window, cx));
                }
                if let Some((bounds, mask)) = dots {
                    window.with_content_mask(Some(mask), |window| paint_dots(bounds, time, window, cx));
                }
            },
        )
        .absolute()
        .size_0()
    }
}

/// Solo la parte iluminada del texto; lo demás es transparente y deja ver el del chat.
fn shine(text: &SharedString, time: f32, style: &TextStyle) -> Div {
    let sweep = time % SHINE_PERIOD / SWEEP;
    let center = sweep * (1. + 2. * SHINE_WIDTH) - SHINE_WIDTH;
    let count = text.chars().count().max(1) as f32;
    let light: Hsla = rgb(palette::TEXT).into();
    // Por tramos y no con `with_highlights`: esa mezcla los colores con el del texto y conserva su transparencia.
    let runs = text
        .chars()
        .enumerate()
        .map(|(number, letter)| {
            let distance = (((number as f32 + 0.5) / count - center).abs() / SHINE_WIDTH).min(1.);
            TextRun {
                color: light.opacity((1. + (distance * PI).cos()) / 2.),
                ..style.to_run(letter.len_utf8())
            }
        })
        .collect();
    div()
        .text_size(px(14.))
        .line_height(px(21.))
        .truncate()
        .child(StyledText::new(text.clone()).with_runs(runs))
}

/// Cuatro puntos en cuadrado. Se cruzan dos opuestos y después los otros dos.
fn paint_dots(area: Bounds<Pixels>, time: f32, window: &mut Window, cx: &mut App) {
    let turn = time / SWAP;
    let progress = turn.fract();
    let (across, down) = (path(&HORIZONTAL, progress), path(&VERTICAL, progress));
    let first_pair = turn as u32 % 2 == 0;
    // Esquinas desde las que sale cada punto: columna y fila.
    for (column, row) in [(0., 0.), (1., 1.), (1., 0.), (0., 1.)] {
        let moves = (column == row) == first_pair;
        let along = |corner: f32, progress: f32| {
            if moves { corner + (1. - 2. * corner) * progress } else { corner }
        };
        let offset = point(along(column, across), along(row, down)).map(|part| px(part * (DOTS - DOT)));
        // Como transformación no se redondea a píxeles enteros, y el movimiento se ve continuo.
        let transformation = TransformationMatrix::unit().translate(offset.scale(window.scale_factor()));
        let bounds = Bounds::new(area.origin, size(px(DOT), px(DOT)));
        let color = rgb(palette::ACCENT).into();
        let _ = window.paint_svg(bounds, "live-dot".into(), Some(DOT_SVG), transformation, color, cx);
    }
}

fn path(points: &[f32; 11], progress: f32) -> f32 {
    let position = progress.clamp(0., 1.) * 10.;
    let index = (position as usize).min(9);
    points[index] + (points[index + 1] - points[index]) * (position - index as f32)
}

/// Aro que gira. Lo mueve la tarjeta gráfica, sin volver a dibujar la ventana.
pub fn ring(side: f32) -> impl IntoElement {
    const TRACK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none" stroke="black" stroke-width="2.5"><circle cx="12" cy="12" r="9.5"/></svg>"#;
    const ARC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="none" stroke="black" stroke-width="2.5" stroke-linecap="round"><path d="M12 2.5a9.5 9.5 0 0 1 9.5 9.5"/></svg>"#;
    let turn =
        TimedTransformation::rotation(Duration::from_secs(1), Transformation::default()).with_max_fps(30.);
    div()
        .relative()
        .flex_shrink_0()
        .size(px(side))
        .child(svg().data(TRACK).absolute().size_full().text_color(rgb(palette::SELECTED)))
        .child(
            svg()
                .data(ARC)
                .absolute()
                .size_full()
                .text_color(rgb(palette::MUTED))
                .with_timed_transformation(turn),
        )
}

/// Punto de un chat en la lista. Mientras Claude trabaja, late; también sin volver a dibujar la ventana.
pub fn mark_dot(mark: Mark) -> impl IntoElement {
    let color = match mark {
        Mark::Working => palette::ACCENT,
        Mark::Waiting => palette::METER_WARNING,
        Mark::Finished => palette::UNSEEN,
    };
    let dot = svg().data(DOT_SVG).flex_shrink_0().size(px(8.)).text_color(rgb(color));
    if mark != Mark::Working {
        return dot;
    }
    dot.with_timed_transformation(
        TimedTransformation::new(Duration::from_millis(900))
            .from(Transformation::alpha(1.))
            .to(Transformation::alpha(0.3))
            .alternate()
            .with_max_fps(30.),
    )
}

/// Contenido de la ventana: el chat, que solo se vuelve a dibujar cuando cambia, y la animación encima.
pub struct Shell {
    chat: Entity<Chat>,
    live: Entity<Live>,
}

impl Shell {
    pub fn new(chat: Entity<Chat>, cx: &App) -> Self {
        let live = chat.read(cx).live.clone();
        Self { chat, live }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(self.chat.clone().cached(StyleRefinement::default().size_full()))
            .child(self.live.clone())
    }
}
