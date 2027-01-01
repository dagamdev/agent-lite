# agent-lite

Ventana de escritorio para Claude Code en Rust y GPUI. Abre `claude --print` y se entiende con él por
JSON, una línea por mensaje. Qué hace y cómo se usa: [README.md](README.md).

## Comandos

```powershell
cargo test -p agent-lite-core                # pruebas; rápidas, no compilan GPUI
cargo test -p agent-lite-core -- --ignored   # necesitan `claude` con sesión; no gastan límite
cargo clippy --workspace --all-targets       # sin avisos antes de un commit
cargo fmt --all
cargo build --release                        # target\release\agent-lite.exe
```

- La primera compilación de GPUI tarda y gasta mucha RAM: no subir `jobs` en `.cargo/config.toml`.
- Windows no deja sobrescribir un `.exe` abierto: si falla el enlazado, hay que cerrar la aplicación.
- `src/` no tiene pruebas automáticas: los cambios de interfaz se comprueban abriendo la ventana.

## Código

- Nombres en inglés; comentarios, textos de la interfaz y documentación, en español. Los comentarios
  explican el porqué.
- La lógica que se pueda probar sin ventana va en `core/`, que no depende de GPUI.

| Archivo | Contenido |
|---|---|
| `core/src/protocol.rs` | Traduce los mensajes `stream-json` a `Event` y crea las respuestas |
| `core/src/session.rs` | Proceso de `claude`, con lectura y escritura en hilos; consulta suelta del uso |
| `core/src/history.rs` | Lista y carga los chats de `~/.claude/projects` |
| `core/src/usage.rs` | Interpreta la respuesta de `get_usage` |
| `core/src/search.rs`, `core/src/trail.rs` | Comparación de textos del buscador; recorrido de las flechas |
| `src/chat.rs` | Vista principal y todo el estado: eventos, permisos, barra de título y cuadro de mensaje |
| `src/sidebar.rs`, `src/usage_meter.rs` | Barra lateral y su pie |
| `src/smooth_scroll.rs` | Reparte cada salto de la rueda en pasos de píxeles que reenvía a la ventana |
| `src/palette.rs` | Todos los colores y su traslado al tema de los componentes |

## Seguridad: no romper

- El permiso muestra la petición completa, sin recortar ni omitir campos, y con los caracteres invisibles
  a la vista (`permission_detail`).
- Los botones del permiso ignoran los clics durante `READ_DELAY`, también al pasar al siguiente.
- `claude` arranca siempre con `--permission-mode default`.
- Solo se cargan imágenes incrustadas: una remota podría sacar datos.
- No leer ni guardar credenciales. Lo que dependa de la cuenta se le pide a `claude`.
- Un chat abierto en otro proceso se continúa con `--fork-session`: dos procesos estropearían el registro.

## Trampas

- El formato de Claude Code cambia entre versiones: lo que no se reconoce se omite, sin fallar.
- Hay que contestar toda `control_request`, aunque sea con un error; si no, Claude se queda esperando.
- Soltar una `Session` puede bloquear hasta 3 s: se hace en segundo plano, con `close_session`.
- `gpui-kit` está fijado a una versión exacta porque su API cambia entre versiones.
- `KeyBinding::new` falla al arrancar, no al compilar, si el atajo no es válido. El alias
  `secondary-` no sirve ahí.
- Los botones de la barra de título necesitan `occlude()`; sin él, Windows arrastra la ventana.
- `assets/logo.ico` sale de `assets/logo.svg`, con tamaños de 16 a 256 px: si cambia uno, rehacer el otro.
- Repositorio público: ni rutas personales ni chats reales en capturas, pruebas o documentación.
