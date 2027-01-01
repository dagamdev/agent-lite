//! Zona que se desplaza en vertical, con su barra.
//!
//! `overflow_y_scrollbar`, de los componentes, consume la rueda antes de que la barra se entere, y esta solo
//! aparecía al pasar el ratón por encima. Aquí la barra recibe el mismo evento que el contenido.

use gpui_kit::{component::scroll::ScrollableElement as _, *};

#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    content: AnyElement,
}

/// Ocupa todo el sitio de su contenedor. El alto de `content` debe salir de lo que contiene.
pub fn scroll_area(id: impl Into<ElementId>, content: impl IntoElement) -> ScrollArea {
    ScrollArea { id: id.into(), content: content.into_any_element() }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state(self.id.clone(), cx, |_, _| ScrollHandle::new()).read(cx).clone();
        div()
            // La barra se identifica por el lugar del código: sin esto, todas las zonas compartirían la suya.
            .id((self.id.clone(), "area"))
            .relative()
            .size_full()
            .child(
                div().id(self.id).size_full().overflow_y_scroll().track_scroll(&handle).child(self.content),
            )
            .vertical_scrollbar(&handle)
    }
}
