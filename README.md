<img src="assets/logo.svg" width="72" alt="Logo de Agent Lite">

# agent-lite

Agent Lite es una ventana de escritorio ligera para [Claude Code](https://claude.com/claude-code),
escrita en Rust con [GPUI](https://www.gpui.rs). Usa el comando `claude` que ya tienes instalado y su
inicio de sesión: no pide ni guarda claves.

![Un chat con una petición de permiso, la lista de chats y el uso del plan](assets/screenshot.png)

> Estado: prototipo, probado solo en Windows 11. La interfaz está en español.
>
> Proyecto independiente, sin relación con Anthropic. «Claude» es una marca de Anthropic.

- **Chat en directo**: la respuesta aparece según llega, con Markdown.
- **Chats anteriores**: la barra lateral los agrupa por carpeta, también los de la app de Claude y la
  terminal, y se pueden continuar.
- **Buscador**: encuentra chats por título o carpeta, sin importar tildes ni mayúsculas.
- **Uso del plan**: lo gastado del límite de 5 horas y del semanal, y cuándo se restablece cada uno.
- **Permisos a la vista**: muestra completo lo que Claude quiere ejecutar o escribir, y no sigue hasta
  que se pulsa «Permitir una vez» o «Rechazar». Los botones ignoran los clics durante 0,7 s para que
  un doble clic no apruebe la petición siguiente.
- **Poca memoria**: no usa un navegador por dentro, y el proceso de Claude Code no se abre hasta enviar
  el primer mensaje.

## Instalación

No hay versiones compiladas: hay que compilarlo. Requisitos en Windows:

- [Rust](https://rustup.rs) 1.100 o posterior.
- Las herramientas de C++ de Visual Studio 2022, con el SDK de Windows.
- [Claude Code](https://code.claude.com/docs) con la sesión iniciada (`claude auth login`).

```powershell
git clone https://github.com/dagamdev/agent-lite.git
cd agent-lite
cargo build --release
```

La primera compilación es larga. `.cargo/config.toml` la limita a 2 tareas para no agotar la RAM; si
tienes de sobra, puedes subir ese número.

## Uso

```powershell
.\target\release\agent-lite.exe                              # la carpeta se elige en la ventana
.\target\release\agent-lite.exe <carpeta>                    # abre una carpeta concreta
.\target\release\agent-lite.exe <carpeta> --model sonnet     # con otro modelo
```

- «Intro» envía y «Mayús+Intro» salta de línea.
- «Nuevo» empieza un chat en la carpeta actual; el «+» de una carpeta, en esa carpeta.
- «Ctrl+K» va al buscador: «Intro» abre el primer resultado y «Esc» borra la búsqueda.
- Las flechas de la barra de título, o los botones laterales del ratón, recorren los chats vistos desde que
  se abrió la ventana.
- El uso se consulta al abrir la ventana, después de cada respuesta y al volver a ella si han pasado
  más de 5 minutos. Un clic en los medidores lo actualiza. Consultarlo no gasta límite.
- Un chat abierto en otro programa se continúa en una copia, para no estropear el original.
- Las carpetas que ya no existen salen al final: sus chats se pueden leer, pero no continuar.

## Privacidad

- La aplicación no envía datos por su cuenta: toda la comunicación con Anthropic la hace Claude Code.
- Los chats se leen de la carpeta de Claude Code (`~/.claude/projects`, o la que indique
  `CLAUDE_CONFIG_DIR`) y no se copian a otro sitio.
- Las imágenes remotas de las respuestas no se cargan, para que no puedan enviar datos fuera.

## Cómo funciona

```
ventana (src/) ── eventos ──< session.rs >── JSON por líneas ── claude --print
                                   │
                              protocol.rs
```

- `core/`: habla con Claude Code y lee los chats guardados. No depende de la interfaz.
- `src/`: la ventana.

[CLAUDE.md](CLAUDE.md) explica cada archivo y las normas para cambiar el código.

## Pruebas

```powershell
cargo test -p agent-lite-core                # no compila GPUI
cargo test -p agent-lite-core -- --ignored   # con la cuenta real, sin gastar límite
```

## Límites conocidos

- Siempre arranca en modo manual, pero Claude Code no pregunta por lo que ya permitan las reglas de su
  configuración ni por las acciones de solo lectura.
- Un solo chat a la vez: para cambiar hay que esperar a que Claude termine o detenerlo.
- De un chat largo se muestran las últimas 400 entradas. No aparecen los fijados ni se distinguen los
  archivados de la app de Claude.
- El buscador mira el título y la carpeta, no el contenido de los chats.
- El formato de los chats guardados es interno de Claude Code, y la consulta del uso es experimental:
  ambos pueden cambiar con una versión nueva.
- Sin un chat en marcha, consultar el uso abre `claude` durante unos segundos.
- Claude no puede hacer preguntas con opciones: `AskUserQuestion` está desactivada.

## Licencia

[MIT](LICENSE).
