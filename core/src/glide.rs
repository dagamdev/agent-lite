//! Movimiento de la rueda del ratón: arranca y frena con suavidad, como en Chromium.
//!
//! Si llega otra muesca a medio camino, la curva nueva empieza a la velocidad que llevaba la anterior. Sin eso,
//! girar la rueda sin parar se ve a tirones.

/// Puntos de control de la curva «ease-in-out».
const X1: f32 = 0.42;
const X2: f32 = 0.58;
/// Segundos que dura un recorrido corto y uno largo, y las distancias en píxeles entre las que se reparte. Cuanto
/// más lejos hay que ir, menos se tarda: así un giro rápido no va con retraso.
const DURATION: (f32, f32) = (0.2, 0.1);
const DISTANCE: (f32, f32) = (120., 480.);

/// Recorrido en un eje. Las posiciones se cuentan desde donde empezó el último tramo.
#[derive(Debug, Default)]
pub struct Glide {
    /// Lo que falta al empezar el tramo; cero si está parado.
    distance: f32,
    duration: f32,
    elapsed: f32,
    /// Pendiente inicial de la curva: la velocidad que se traía.
    slope: f32,
    /// Lo ya entregado de este tramo, en píxeles enteros de la pantalla.
    sent: f32,
}

impl Glide {
    pub fn is_moving(&self) -> bool {
        self.distance != 0.
    }

    /// Añade recorrido. Al cambiar de sentido se olvida lo pendiente, para que responda al momento.
    pub fn add(&mut self, delta: f32) {
        if delta == 0. {
            return;
        }
        let pending = self.distance - self.sent;
        if !self.is_moving() || pending * delta <= 0. {
            *self = Self { distance: delta, duration: duration_for(delta), ..Self::default() };
            return;
        }
        let distance = pending + delta;
        let velocity = self.velocity();
        let mut duration = duration_for(distance);
        if velocity * distance > 0. {
            // Si ya iba deprisa no debe frenar para gastar el tiempo que le toca; el margen es para la frenada.
            duration = duration.min(distance / velocity * 2.5);
        }
        *self = Self { distance, duration, slope: velocity * duration / distance, ..Self::default() };
    }

    /// Píxeles que toca avanzar tras `seconds`. Son enteros de la pantalla, según su escala: con fracciones, el
    /// texto y los fondos se redondearían por separado y temblarían.
    pub fn advance(&mut self, seconds: f32, scale: f32) -> f32 {
        if !self.is_moving() {
            return 0.;
        }
        self.elapsed += seconds;
        let finished = self.elapsed >= self.duration;
        let position = if finished { self.distance } else { self.distance * self.curve().0 };
        let step = ((position - self.sent) * scale).round() / scale;
        self.sent += step;
        if finished {
            *self = Self::default();
        }
        step
    }

    /// Píxeles por segundo en este momento.
    fn velocity(&self) -> f32 {
        self.curve().1 * self.distance / self.duration
    }

    /// Parte recorrida y pendiente de la curva en el instante actual.
    fn curve(&self) -> (f32, f32) {
        let time = (self.elapsed / self.duration).clamp(0., 1.);
        let bezier =
            |s: f32, a: f32, b: f32| 3. * (1. - s).powi(2) * s * a + 3. * (1. - s) * s * s * b + s.powi(3);
        let speed = |s: f32, a: f32, b: f32| {
            3. * (1. - s).powi(2) * a + 6. * (1. - s) * s * (b - a) + 3. * s * s * (1. - b)
        };
        // El tiempo siempre crece con el parámetro, así que basta con ir partiendo por la mitad.
        let (mut low, mut high) = (0., 1.);
        for _ in 0..20 {
            let middle = (low + high) / 2.;
            if bezier(middle, X1, X2) < time { low = middle } else { high = middle }
        }
        let s = (low + high) / 2.;
        let y1 = self.slope * X1;
        (bezier(s, y1, 1.), speed(s, y1, 1.) / speed(s, X1, X2))
    }
}

/// Tiempo entre fotogramas contado en refrescos de la pantalla.
///
/// El aviso de cada fotograma llega unos milisegundos antes o después, pero la pantalla cambia a intervalos exactos.
/// Con el tiempo medido, los pasos saldrían desiguales aunque no se pierda ningún fotograma.
#[derive(Debug, Default)]
pub struct FrameClock {
    /// Retraso del último aviso respecto al ritmo de la pantalla, en segundos.
    drift: f32,
}

impl FrameClock {
    /// Parte del retraso que se corrige en cada fotograma, para acabar siguiendo el ritmo sea cual sea el comienzo.
    const CORRECTION: f32 = 0.1;

    /// `elapsed` es el tiempo medido desde el fotograma anterior e `interval`, lo que dura un refresco.
    pub fn tick(&mut self, elapsed: f32, interval: f32) -> f32 {
        let time = self.drift + elapsed;
        let frames = (time / interval).round().max(0.);
        self.drift = (time - frames * interval) * (1. - Self::CORRECTION);
        frames * interval
    }
}

fn duration_for(distance: f32) -> f32 {
    let far = ((distance.abs() - DISTANCE.0) / (DISTANCE.1 - DISTANCE.0)).clamp(0., 1.);
    DURATION.0 + (DURATION.1 - DURATION.0) * far
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1. / 60.;

    /// Pasos hasta que se para, con una muesca nueva cada `every` fotogramas.
    fn steps(notches: usize, every: usize, scale: f32) -> Vec<f32> {
        let (mut glide, mut steps) = (Glide::default(), Vec::new());
        for frame in 0.. {
            if frame % every == 0 && frame / every < notches {
                glide.add(100.);
            }
            if !glide.is_moving() {
                break;
            }
            steps.push(glide.advance(FRAME, scale));
        }
        steps
    }

    #[test]
    fn one_notch_starts_and_stops_softly() {
        let steps = steps(1, 1, 1.);
        assert_eq!(steps.iter().sum::<f32>(), 100.);
        assert_eq!(steps.len(), 12);
        let fastest = steps.iter().copied().fold(0., f32::max);
        assert!(steps[0] <= 3. && steps[11] <= 3. && fastest <= 16., "{steps:?}");
    }

    #[test]
    fn a_steady_spin_keeps_its_speed() {
        // Una muesca cada 100 ms, que es un giro tranquilo.
        let steps = steps(10, 6, 1.);
        assert_eq!(steps.iter().sum::<f32>(), 1000.);
        let middle = &steps[12..54];
        let (slowest, fastest) =
            middle.iter().fold((f32::MAX, 0f32), |(low, high), step| (low.min(*step), high.max(*step)));
        assert!(fastest <= slowest * 1.6, "{steps:?}");
    }

    #[test]
    fn a_fast_spin_does_not_lag_behind() {
        let steps = steps(10, 1, 1.);
        assert_eq!(steps.iter().sum::<f32>(), 1000.);
        assert!(steps.len() <= 10 + 12, "{steps:?}");
        assert!(steps.iter().all(|step| *step >= 0.), "{steps:?}");
    }

    #[test]
    fn turning_back_answers_at_once() {
        let mut glide = Glide::default();
        glide.add(300.);
        (0..5).for_each(|_| _ = glide.advance(FRAME, 1.));
        glide.add(-100.);
        let back: f32 = std::iter::from_fn(|| glide.is_moving().then(|| glide.advance(FRAME, 1.))).sum();
        assert_eq!(back, -100.);
    }

    #[test]
    fn counts_screen_refreshes_instead_of_measured_time() {
        let mut clock = FrameClock::default();
        // Avisos con hasta 5 ms de variación; en el quinto se perdió un fotograma.
        let times = [0.021, 0.012, 0.0195, 0.0137, 0.0332, 0.0171, 0.0119, 0.0213];
        let frames: Vec<_> = times.iter().map(|time| (clock.tick(*time, FRAME) / FRAME).round()).collect();
        assert_eq!(frames, [1., 1., 1., 1., 2., 1., 1., 1.]);
    }

    #[test]
    fn steps_are_whole_screen_pixels() {
        for step in steps(3, 4, 1.25) {
            let pixels = step * 1.25;
            assert!((pixels - pixels.round()).abs() < 1e-3, "{step}");
        }
    }
}
