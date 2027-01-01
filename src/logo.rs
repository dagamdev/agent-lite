//! Logo de la aplicación, el mismo dibujo que el icono del ejecutable.

use std::sync::{Arc, LazyLock};

use gpui_kit::*;

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../assets/logo.svg").to_vec()))
});

pub fn logo(side: Pixels) -> Img {
    img(LOGO.clone()).size(side).flex_shrink_0()
}
