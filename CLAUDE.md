# claulite

Ventana de escritorio para Claude Code en Rust y GPUI. Abre `claude --print` y se entiende con él por
JSON, una línea por mensaje. Qué hace y cómo se usa: [README.md](README.md).

## Comandos

```powershell
cargo test -p claulite-core                  # pruebas; rápidas, no compilan GPUI
cargo test -p claulite-core -- --ignored     # necesitan `claude` con sesión; no gastan límite
cargo clippy --workspace --all-targets       # sin avisos antes de un commit
cargo fmt --all
cargo build --release                        # target\release\claulite.exe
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
| `core/src/app_tools.rs` | Herramientas propias que se ofrecen a Claude: mover el chat a otra carpeta y la lista de pasos |
| `core/src/plan.rs` | Lista de pasos del encargo, con el mismo formato que la de la app de Claude |
| `core/src/session.rs` | Proceso de `claude`, con lectura y escritura en hilos; consulta suelta del uso |
| `core/src/history.rs` | Lista, carga, mueve y elimina los chats de `~/.claude/projects` |
| `core/src/activity.rs` | Herramientas usadas: resumen, resultado, imágenes y líneas cambiadas |
| `core/src/info.rs`, `core/src/usage.rs` | Modelos, comandos, ajustes en uso y contexto; límites del plan |
| `core/src/git.rs`, `core/src/settings.rs` | Rama y cambios sin confirmar; preferencias en disco |
| `core/src/search.rs`, `core/src/trail.rs` | Comparación de textos del buscador; recorrido de las flechas |
| `src/chat.rs` | La ventana: qué chat se ve, los que siguen en segundo plano, envío, navegación y columnas |
| `src/conversation.rs` | Un chat: su proceso, sus entradas, sus permisos y lo que cambia con cada evento |
| `src/transcript.rs` | Entradas de la conversación y cómo se dibujan |
| `src/live.rs` | Puntos y brillo mientras Claude trabaja, encima del chat en caché; `ring`, el aro que gira; `mark_dot`, el punto de la lista |
| `src/composer.rs` | Cuadro de mensaje y lo que ofrece cada uno de sus menús; `Setup`, las opciones de cada chat |
| `src/menu.rs` | Menús propios del cuadro: valor a la derecha, números, buscador y un nivel de submenú |
| `src/request.rs` | Permisos, planes y preguntas en espera |
| `src/panel.rs`, `src/details.rs` | Columnas de la derecha: cambios y archivos; entorno del chat |
| `src/sidebar.rs`, `src/usage_meter.rs` | Barra lateral y su pie |
| `src/scroll_area.rs` | Zona con barra de desplazamiento; usarla en vez de `overflow_y_scrollbar`, que no la muestra con la rueda |
| `core/src/glide.rs` | Curva del desplazamiento con la rueda, como la de Chromium, y cuenta de refrescos de pantalla |
| `src/smooth_scroll.rs` | Reparte cada salto de la rueda en pasos de píxeles que reenvía a la ventana |
| `src/icons.rs` | Tamaños de los iconos y los que no trae el paquete básico; usar sus `button` e `icon_button`, que ponen el cursor de la mano |
| `src/palette.rs` | Todos los colores y su traslado al tema de los componentes |

## Seguridad: no romper

- El permiso muestra la petición completa, sin recortar ni omitir campos, y con los caracteres invisibles
  a la vista (`permission_detail`).
- Los botones del permiso ignoran los clics durante `READ_DELAY`, también al pasar al siguiente y al volver a un chat
  que lo tenía en espera.
- El modo de permisos vuelve a manual en cada chat y no se guarda. No se ofrece `bypassPermissions`.
- El plan de `ExitPlanMode` se muestra con formato, pero cualquier otro campo de la petición va debajo, tal cual.
- Los enlaces a archivos se abren en el panel, nunca con el programa del sistema.
- `change_directory` no pasa por los permisos de Claude Code: la ventana tiene que preguntar siempre. Solo admite
  carpetas de este equipo, porque consultar una de red envía las credenciales de Windows.
- Git se consulta sin `fsmonitor`, `ext-diff` ni `textconv`: un repositorio ajeno podría ejecutar programas.
- Solo se cargan imágenes incrustadas: una remota podría sacar datos.
- No leer ni guardar credenciales. Lo que dependa de la cuenta se le pide a `claude`.
- Un chat abierto en otro proceso se continúa con `--fork-session`: dos procesos estropearían el registro.

## Trampas

- El formato de Claude Code cambia entre versiones: lo que no se reconoce se omite, sin fallar.
- Modelo, modo, esfuerzo y contexto van por `control_request` (`Query`) y no gastan límite. El prefijo del
  identificador dice a qué contesta cada respuesta.
- El contexto de un chat guardado se pide con `--resume` y `--no-session-persistence`: sin lo segundo, Claude Code
  escribiría en su registro.
- Hay que contestar toda `control_request`, aunque sea con un error; si no, Claude se queda esperando.
- Las herramientas propias se anuncian en el primer `initialize` (`Query::Start`) y sus llamadas llegan como
  `mcp_message`. En las consultas sueltas se usa `Query::Info`, porque nadie contestaría esos mensajes.
- Un chat se mueve con su proceso cerrado: se cambia de sitio su registro y se le añade `relocated`.
- Puede haber varios chats trabajando. Una tarea que acabe más tarde debe buscar el suyo por `key` (`Chat::find`), no
  usar `shown`: entretanto se pudo abrir otro. `id` no sirve, porque un chat nuevo tarda en tenerlo.
- Un chat en segundo plano solo llama a `cx.notify()` cuando cambia su punto.
- `set_value` deja el cursor al principio en un campo de varias líneas: usar `composer::replace_text`.
- Soltar una `Session` puede bloquear hasta 3 s: se hace en segundo plano, con `close_session`.
- `gpui-kit` está fijado a una versión exacta porque su API cambia entre versiones.
- Si cambia la altura de una entrada de la lista, hay que llamar a `remeasure`.
- La lista tiene una fila más que `entries`: la última muestra los pasos, lo que Claude hace ahora y la tanda de
  herramientas en curso, que mientras tanto no se dibuja en su sitio.
- El aviso de cada fotograma llega con varios milisegundos de variación: para mover algo con suavidad hay que contar
  refrescos (`FrameClock`) y no el tiempo medido. Al grabar la pantalla para medirlo, muestrear más deprisa que ella.
- `Chat` va en caché dentro de `live::Shell`: solo se vuelve a dibujar con `cx.notify()`. Lo que se anime a la vez va en
  `live.rs` o con `with_timed_transformation`; `Spinner` y `with_animation` redibujarían la ventana entera.
- Las imágenes descodificadas no se liberan solas: `reset` llama a `remove_asset`.
- `KeyBinding::new` falla al arrancar, no al compilar, si el atajo no es válido. El alias
  `secondary-` no sirve ahí.
- Los botones de la barra de título necesitan `occlude()`; sin él, Windows arrastra la ventana.
- `assets/logo.ico` sale de `assets/logo.svg`, con tamaños de 16 a 256 px: si cambia uno, rehacer el otro.
- Repositorio público: ni rutas personales ni chats reales en capturas, pruebas o documentación.
