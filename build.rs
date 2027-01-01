//! Pone el icono al ejecutable de Windows. GPUI usa el recurso 1 también para la ventana.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/logo.ico");
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("no se pudo añadir el icono");
}
