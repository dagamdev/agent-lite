//! Iconos: tamaños comunes y los que no trae el paquete básico de los componentes.

pub use gpui_kit::assets::IconName;
use gpui_kit::{
    assets::{Assets, icon_assets},
    component::{
        Icon,
        button::{Button, ButtonVariants as _},
    },
    *,
};

/// Tamaño del recuadro. El dibujo ocupa algo menos: unos 14 a 17 px de 20.
pub const LARGE: f32 = 20.;
pub const MEDIUM: f32 = 16.;
pub const SMALL: f32 = 14.;

icon_assets!(
    ExtraIcons,
    [
        GitBranch,
        List,
        Brain,
        StickyNote,
        Diff,
        Paperclip,
        Maximize2,
        Minimize2,
        ListFilter,
        SquarePen,
        SquareSlash,
        ShieldCheck,
        FoldVertical
    ]
);

/// Iconos básicos y, si falta alguno, los añadidos aquí.
pub struct AppIcons;

impl AssetSource for AppIcons {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = Assets.list(path)?;
        names.extend(ExtraIcons.list(path)?);
        Ok(names)
    }
}

pub fn icon(name: IconName, side: f32) -> Icon {
    Icon::new(name).size(px(side))
}

/// Botón con solo un icono. `Button::icon` impone su propio tamaño, más pequeño, y por eso va como contenido.
pub fn icon_button(id: impl Into<ElementId>, name: IconName, side: f32) -> Button {
    Button::new(id).ghost().p_0().size(px(side + 8.)).child(icon(name, side))
}
