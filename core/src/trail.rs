//! Recorrido de los chats vistos, para ir atrás y adelante como en un navegador.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Back,
    Forward,
}

pub struct Trail<T> {
    places: Vec<T>,
    position: usize,
}

impl<T: PartialEq> Trail<T> {
    pub fn new(start: T) -> Self {
        Self { places: vec![start], position: 0 }
    }

    /// Añade un sitio y olvida los que quedaban por delante.
    pub fn visit(&mut self, place: T) {
        if self.places[self.position] != place {
            self.places.truncate(self.position + 1);
            self.places.push(place);
            self.position += 1;
        }
    }

    pub fn current(&self) -> &T {
        &self.places[self.position]
    }

    /// Cambia el sitio actual sin añadir otro: por ejemplo, un chat nuevo que ya tiene identificador.
    pub fn replace(&mut self, place: T) {
        self.places[self.position] = place;
    }

    /// Cambia un sitio en todo el recorrido, aunque no sea el actual.
    pub fn rename(&mut self, old: &T, new: T)
    where
        T: Clone,
    {
        for place in self.places.iter_mut().filter(|place| *place == old) {
            *place = new.clone();
        }
    }

    /// Sitio más cercano en esa dirección, sin contar los que ya no están disponibles.
    pub fn peek(&self, direction: Direction, available: impl Fn(&T) -> bool) -> Option<&T> {
        self.find(direction, available).map(|position| &self.places[position])
    }

    /// Va a ese mismo sitio y lo devuelve.
    pub fn go(&mut self, direction: Direction, available: impl Fn(&T) -> bool) -> Option<&T> {
        self.position = self.find(direction, available)?;
        Some(self.current())
    }

    fn find(&self, direction: Direction, available: impl Fn(&T) -> bool) -> Option<usize> {
        let usable = |position: &usize| {
            let place = &self.places[*position];
            // Al saltarse un chat borrado, el siguiente puede ser el que ya se está viendo.
            place != self.current() && available(place)
        };
        match direction {
            Direction::Back => (0..self.position).rev().find(usable),
            Direction::Forward => (self.position + 1..self.places.len()).find(usable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Direction::*, *};

    #[test]
    fn goes_back_and_forward() {
        let mut trail = Trail::new("new");
        trail.visit("a");
        trail.visit("a");
        trail.visit("b");
        assert_eq!(trail.peek(Forward, |_| true), None);
        assert_eq!(trail.go(Back, |_| true), Some(&"a"));
        assert_eq!(trail.go(Back, |_| true), Some(&"new"));
        assert_eq!(trail.go(Back, |_| true), None);
        assert_eq!(trail.go(Forward, |_| true), Some(&"a"));
        // Abrir otro chat desde aquí descarta lo que había por delante.
        trail.visit("c");
        assert_eq!(trail.peek(Forward, |_| true), None);
        assert_eq!(trail.peek(Back, |_| true), Some(&"a"));
    }

    #[test]
    fn skips_places_that_no_longer_exist() {
        let mut trail = Trail::new("a");
        trail.visit("deleted");
        trail.visit("b");
        let exists = |place: &&str| *place != "deleted";
        assert_eq!(trail.go(Back, exists), Some(&"a"));
        assert_eq!(trail.go(Forward, exists), Some(&"b"));
        trail.replace("a");
        assert_eq!(trail.peek(Back, exists), None);
    }

    #[test]
    fn renames_a_place_that_is_no_longer_the_current_one() {
        let mut trail = Trail::new("started");
        trail.visit("b");
        trail.rename(&"started", "a");
        assert_eq!(trail.current(), &"b");
        assert_eq!(trail.go(Back, |_| true), Some(&"a"));
    }
}
