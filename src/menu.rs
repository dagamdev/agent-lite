//! Menús del cuadro de mensaje: etiquetas, valores a la derecha, números y un nivel de submenú.
//!
//! Los del paquete de componentes no admiten nada a la derecha de un submenú ni un buscador.

use std::{cell::Cell, cell::RefCell, collections::HashMap, rc::Rc};

use gpui_kit::{
    component::{
        Selectable as _,
        button::Button,
        h_flex,
        input::{Escape, Input, InputState, MoveDown, MoveUp},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    chat::Chat,
    icons::{self, IconName, icon},
    palette,
};

/// Separación entre el menú y lo que lo abre, y entre el menú y el borde de la ventana.
const GAP: f32 = 6.;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Add,
    Folder,
    Mode,
    Model,
}

pub type Action = Rc<dyn Fn(&mut Chat, &mut Window, &mut Context<Chat>)>;

pub enum Then {
    Run(Action),
    Open { width: f32, rows: Vec<Row> },
}

pub enum Row {
    Search,
    Heading(SharedString),
    Note(SharedString),
    Separator,
    Item(Item),
}

pub struct Item {
    pub label: SharedString,
    icon: Option<IconName>,
    /// Segunda línea, más pequeña.
    detail: Option<SharedString>,
    badge: Option<(SharedString, bool)>,
    /// A la derecha: un atajo o el valor actual.
    hint: Option<SharedString>,
    checked: bool,
    disabled: bool,
    then: Then,
}

impl Item {
    pub fn run(
        label: impl Into<SharedString>,
        action: impl Fn(&mut Chat, &mut Window, &mut Context<Chat>) + 'static,
    ) -> Self {
        Self::new(label, Then::Run(Rc::new(action)))
    }

    pub fn open(label: impl Into<SharedString>, width: f32, rows: Vec<Row>) -> Self {
        Self::new(label, Then::Open { width, rows })
    }

    fn new(label: impl Into<SharedString>, then: Then) -> Self {
        Self {
            label: label.into(),
            icon: None,
            detail: None,
            badge: None,
            hint: None,
            checked: false,
            disabled: false,
            then,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn badge(mut self, text: impl Into<SharedString>, warning: bool) -> Self {
        self.badge = Some((text.into(), warning));
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl From<Item> for Row {
    fn from(item: Item) -> Self {
        Row::Item(item)
    }
}

type Place = Rc<Cell<Bounds<Pixels>>>;

/// Qué menú está abierto. Solo puede haber uno.
pub struct Menu {
    open: Option<Kind>,
    selected: Option<usize>,
    flyout: Option<usize>,
    flyout_selected: Option<usize>,
    focus: FocusHandle,
    pub search: Entity<InputState>,
    /// Sitios en la ventana, medidos al dibujar: sirven para colocar el submenú y saber si se pulsó fuera.
    trigger_place: Place,
    menu_place: Place,
    flyout_place: Place,
    row_places: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
}

/// Apunta dónde queda un elemento, sin dibujar nada.
fn measure(store: impl FnOnce(Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(move |bounds, _, _| store(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

/// Siguiente elemento que se puede elegir en ese sentido, dando la vuelta al final.
fn step(rows: &[Row], from: Option<usize>, forward: bool) -> Option<usize> {
    let usable = |index: &usize| matches!(&rows[*index], Row::Item(item) if !item.disabled);
    let count = rows.len();
    let start = from.unwrap_or(if forward { count.saturating_sub(1) } else { 0 });
    (1..=count)
        .map(|offset| if forward { (start + offset) % count } else { (start + count - offset) % count })
        .find(usable)
}

impl Menu {
    pub fn new(search: Entity<InputState>, cx: &mut App) -> Self {
        Self {
            open: None,
            selected: None,
            flyout: None,
            flyout_selected: None,
            focus: cx.focus_handle(),
            search,
            trigger_place: Rc::default(),
            menu_place: Rc::default(),
            flyout_place: Rc::default(),
            row_places: Rc::default(),
        }
    }

    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_string()
    }

    fn select(&mut self, selected: Option<usize>) {
        self.selected = selected;
        self.flyout = None;
        self.flyout_selected = None;
    }

    pub fn close(&mut self) {
        self.open = None;
        self.select(None);
    }

    fn toggle(&mut self, kind: Kind, window: &mut Window, cx: &mut App) -> bool {
        let opening = self.open != Some(kind);
        self.close();
        if opening {
            self.open = Some(kind);
            self.row_places.borrow_mut().clear();
            if kind == Kind::Folder {
                self.search.update(cx, |search, cx| {
                    search.set_value("", window, cx);
                    search.focus(window, cx);
                });
            } else {
                window.focus(&self.focus, cx);
            }
        }
        opening
    }

    /// Al buscar se resalta el primer resultado, que es el que abre Intro.
    pub fn search_changed(&mut self) {
        self.select(None);
    }

    /// Mueve el resaltado. En un submenú abierto con el teclado, se mueve dentro de él.
    fn move_selection(&mut self, rows: &[Row], forward: bool) {
        if let Some(Row::Item(Item { then: Then::Open { rows, .. }, .. })) =
            self.flyout.map(|index| &rows[index])
            && self.flyout_selected.is_some()
        {
            self.flyout_selected = step(rows, self.flyout_selected, forward);
        } else {
            self.select(step(rows, self.selected, forward));
        }
    }

    /// Acción que corresponde a Intro. Si es un submenú, lo abre.
    pub fn confirm(&mut self, rows: &[Row]) -> Option<Action> {
        let index = self.selected.or_else(|| step(rows, None, true))?;
        let Row::Item(item) = &rows[index] else { return None };
        match (&item.then, self.flyout_selected) {
            (Then::Run(action), _) => Some(action.clone()),
            (Then::Open { rows, .. }, Some(inner)) => match &rows[inner] {
                Row::Item(Item { then: Then::Run(action), .. }) => Some(action.clone()),
                _ => None,
            },
            (Then::Open { rows, .. }, None) => {
                self.selected = Some(index);
                self.flyout = Some(index);
                self.flyout_selected = step(rows, None, true);
                None
            }
        }
    }

    /// Elemento marcado con ese número.
    fn numbered(&self, rows: &[Row], key: &str) -> Option<Action> {
        rows.iter().find_map(|row| match row {
            Row::Item(Item { hint: Some(hint), then: Then::Run(action), .. }) if hint.as_ref() == key => {
                Some(action.clone())
            }
            _ => None,
        })
    }

    /// El botón con su menú. `below` lo abre hacia abajo y `right` lo alinea por la derecha.
    #[expect(clippy::too_many_arguments, reason = "es la descripción completa de un menú")]
    pub fn host(
        &self,
        kind: Kind,
        trigger: Button,
        width: f32,
        below: bool,
        right: bool,
        rows: impl FnOnce() -> Vec<Row>,
        viewport: Size<Pixels>,
        cx: &mut Context<Chat>,
    ) -> Div {
        let open = self.open == Some(kind);
        let trigger_place = self.trigger_place.clone();
        div()
            .relative()
            .child(trigger.selected(open).on_click(cx.listener(move |chat, _, window, cx| {
                let opened = chat.composer.menu.toggle(kind, window, cx);
                if !opened {
                    chat.focus_input(window, cx);
                }
                cx.notify();
            })))
            .when(open, |host| {
                let rows = Rc::new(rows());
                let anchor = match (below, right) {
                    (true, true) => Anchor::TopRight,
                    (true, false) => Anchor::TopLeft,
                    (false, true) => Anchor::BottomRight,
                    (false, false) => Anchor::BottomLeft,
                };
                let flyout = self.render_flyout(&rows, viewport, cx);
                let menu = anchored()
                    .anchor(anchor)
                    .offset(point(px(0.), px(if below { GAP } else { -GAP })))
                    .snap_to_window_with_margin(px(GAP))
                    .child(self.render_panel(&rows, width, cx));
                host.child(measure(move |bounds| trigger_place.set(bounds))).child(
                    deferred(
                        div()
                            .absolute()
                            .map(|corner| if below { corner.top_full() } else { corner.bottom_full() })
                            .map(|corner| if right { corner.right_0() } else { corner.left_0() })
                            .child(menu)
                            .children(flyout),
                    )
                    .with_priority(1),
                )
            })
    }

    fn render_panel(
        &self,
        rows: &Rc<Vec<Row>>,
        width: f32,
        cx: &mut Context<Chat>,
    ) -> impl IntoElement + use<> {
        let place = self.menu_place.clone();
        let (menu, flyout, trigger) =
            (self.menu_place.clone(), self.flyout_place.clone(), self.trigger_place.clone());
        let (up, down, keys) = (rows.clone(), rows.clone(), rows.clone());
        let has_flyout = self.flyout.is_some();
        let children: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.render_row(index, row, false, self.selected == Some(index), cx))
            .collect();
        panel(width)
            .id("menu")
            .role(Role::Menu)
            .track_focus(&self.focus)
            .child(measure(move |bounds| place.set(bounds)))
            .children(children)
            // Con el buscador enfocado, estas teclas llegan como acciones del cuadro de texto.
            .capture_action(cx.listener(move |chat, _: &MoveUp, _, cx| {
                chat.composer.menu.move_selection(&up, false);
                cx.stop_propagation();
                cx.notify();
            }))
            .capture_action(cx.listener(move |chat, _: &MoveDown, _, cx| {
                chat.composer.menu.move_selection(&down, true);
                cx.stop_propagation();
                cx.notify();
            }))
            .capture_action(cx.listener(|chat, _: &Escape, window, cx| {
                cx.stop_propagation();
                chat.close_menu(window, cx);
            }))
            .on_key_down(cx.listener(move |chat, event: &KeyDownEvent, window, cx| {
                let menu = &mut chat.composer.menu;
                match event.keystroke.key.as_str() {
                    "up" => menu.move_selection(&keys, false),
                    "down" => menu.move_selection(&keys, true),
                    "left" => menu.select(menu.selected),
                    "escape" => return chat.close_menu(window, cx),
                    "enter" | "right" => {
                        if let Some(action) = menu.confirm(&keys) {
                            return chat.run_menu_action(&action, window, cx);
                        }
                    }
                    key => {
                        if let Some(action) = menu.numbered(&keys, key) {
                            return chat.run_menu_action(&action, window, cx);
                        }
                    }
                }
                cx.notify();
            }))
            .on_mouse_down_out(cx.listener(move |chat, event: &MouseDownEvent, _, cx| {
                let inside = |place: &Place| place.get().contains(&event.position);
                // El propio botón ya cierra el menú al pulsarlo.
                if !inside(&menu) && !(has_flyout && inside(&flyout)) && !inside(&trigger) {
                    chat.composer.menu.close();
                    cx.notify();
                }
            }))
    }

    fn render_flyout(
        &self,
        rows: &[Row],
        viewport: Size<Pixels>,
        cx: &mut Context<Chat>,
    ) -> Option<impl IntoElement + use<>> {
        let index = self.flyout?;
        let Row::Item(Item { then: Then::Open { width, rows }, .. }) = &rows[index] else { return None };
        let row = *self.row_places.borrow().get(&index)?;
        let menu = self.menu_place.get();
        // A la derecha si cabe; si no, al otro lado.
        let fits = menu.right() + px(width + 2. * GAP) <= viewport.width;
        let (anchor, x) = if fits {
            (Anchor::TopLeft, menu.right() + px(2.))
        } else {
            (Anchor::TopRight, menu.left() - px(2.))
        };
        let place = self.flyout_place.clone();
        let children: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(inner, row)| self.render_row(inner, row, true, self.flyout_selected == Some(inner), cx))
            .collect();
        Some(
            anchored()
                .anchor(anchor)
                .position(point(x, row.top() - px(GAP)))
                .snap_to_window_with_margin(px(GAP))
                .child(
                    panel(*width)
                        .id("submenu")
                        .role(Role::Menu)
                        .max_h(viewport.height - px(2. * GAP))
                        .overflow_y_scroll()
                        .child(measure(move |bounds| place.set(bounds)))
                        .children(children),
                ),
        )
    }

    fn render_row(
        &self,
        index: usize,
        row: &Row,
        inner: bool,
        selected: bool,
        cx: &mut Context<Chat>,
    ) -> AnyElement {
        let muted = |text: &SharedString| {
            div().px(px(10.)).text_size(px(13.)).text_color(rgb(palette::MUTED)).child(text.clone())
        };
        let item = match row {
            Row::Separator => {
                return div()
                    .h(px(1.))
                    .my(px(4.))
                    .mx(px(10.))
                    .flex_shrink_0()
                    .bg(rgb(palette::SELECTED))
                    .into_any_element();
            }
            Row::Heading(text) => {
                return muted(text).py(px(4.)).font_weight(FontWeight::SEMIBOLD).into_any_element();
            }
            Row::Note(text) => return muted(text).py(px(4.)).into_any_element(),
            Row::Search => {
                return div()
                    .mb(px(4.))
                    .border_b_1()
                    .border_color(rgb(palette::SELECTED))
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .bordered(false)
                            .aria_label("Buscar carpetas"),
                    )
                    .into_any_element();
            }
            Row::Item(item) => item,
        };
        let opens = matches!(item.then, Then::Open { .. });
        let action = match &item.then {
            Then::Run(action) => Some(action.clone()),
            Then::Open { .. } => None,
        };
        let highlighted = selected || (!inner && self.flyout == Some(index));
        let places = self.row_places.clone();
        h_flex()
            .id((if inner { "submenu-item" } else { "menu-item" }, index))
            .role(Role::MenuItem)
            .relative()
            .w_full()
            .min_h(px(28.))
            .flex_shrink_0()
            .px(px(10.))
            .gap(px(8.))
            .rounded_md()
            .when(highlighted && !item.disabled, |row| row.bg(rgb(palette::SELECTED)))
            .when(item.disabled, |row| row.opacity(0.45))
            .when(opens && !inner, |row| {
                row.child(measure(move |bounds| {
                    places.borrow_mut().insert(index, bounds);
                }))
            })
            .children(item.icon.map(|name| icon(name, icons::MEDIUM)))
            .child(
                v_flex()
                    .min_w_0()
                    .when(item.detail.is_some(), |text| text.py(px(4.)))
                    .child(div().truncate().child(item.label.clone()))
                    .children(item.detail.as_ref().map(|detail| {
                        div().text_size(px(12.)).text_color(rgb(palette::MUTED)).child(detail.clone())
                    })),
            )
            .children(item.badge.as_ref().map(|(text, warning)| {
                let (color, background) = if *warning {
                    (palette::METER_WARNING, palette::METER_WARNING_TRACK)
                } else {
                    (palette::MUTED, palette::SELECTED)
                };
                h_flex()
                    .px(px(7.))
                    .h(px(18.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(background))
                    .text_color(rgb(color))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text.clone())
            }))
            .child(div().flex_1())
            .children(item.hint.as_ref().map(|hint| {
                div().flex_shrink_0().text_size(px(13.)).text_color(rgb(palette::MUTED)).child(hint.clone())
            }))
            .when(item.checked, |row| {
                row.child(icon(IconName::Check, icons::MEDIUM).text_color(rgb(palette::ACCENT)))
            })
            .when(opens, |row| {
                row.child(icon(IconName::ChevronRight, icons::SMALL).text_color(rgb(palette::MUTED)))
            })
            .when(!item.disabled, |row| {
                row.cursor_pointer()
                    .on_hover(cx.listener(move |chat, hovered: &bool, _, cx| {
                        if *hovered {
                            let menu = &mut chat.composer.menu;
                            if inner {
                                menu.flyout_selected = Some(index);
                            } else {
                                menu.select(Some(index));
                                menu.flyout = opens.then_some(index);
                            }
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |chat, _, window, cx| match &action {
                        Some(action) => chat.run_menu_action(action, window, cx),
                        None => {
                            chat.composer.menu.flyout = Some(index);
                            cx.notify();
                        }
                    }))
            })
            .into_any_element()
    }
}

fn panel(width: f32) -> Div {
    v_flex()
        .occlude()
        .relative()
        .w(px(width))
        .p(px(6.))
        .rounded_xl()
        .border_1()
        .border_color(rgb(palette::SELECTED))
        .bg(rgb(palette::SURFACE))
        .shadow_lg()
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(rgb(palette::TEXT))
}
