<img src="assets/logo.svg" width="72" alt="Logo de Claulite">

# claulite

Claulite es una ventana de escritorio ligera para [Claude Code](https://claude.com/claude-code),
escrita en Rust con [GPUI](https://www.gpui.rs). Usa el comando `claude` que ya tienes instalado y su
inicio de sesión: no pide ni guarda claves.

![Un chat con la actividad desplegada, los cambios de Git al lado y el uso del plan](assets/screenshot.png)

> Estado: prototipo, probado solo en Windows 11. La interfaz está en español.
>
> Proyecto independiente, sin relación con Anthropic. «Claude» es una marca de Anthropic.

- **Chat en directo**: la respuesta aparece según llega, con Markdown.
- **Actividad resumida**: «Leyó a.rs, ejecutó 2 comandos +14 −2». Se despliega para ver cada comando, su
  resultado y las líneas cambiadas.
- **Pasos a la vista**: en los encargos largos, Claude muestra la lista de pasos y por cuál va. Debajo, una línea
  dice lo que hace en ese momento y cuánto lleva.
- **Varios chats a la vez**: al abrir otro, Claude sigue trabajando en el anterior. Un punto en la lista dice cómo va.
- **Cambios y archivos al lado**: los cambios de Git sin confirmar, el árbol de la carpeta y los archivos que
  menciona Claude, con resaltado.
- **Imágenes y PDF**: se pegan, se arrastran o se eligen con «+».
- **Modelo, esfuerzo y permisos**: se cambian sin salir del chat, igual que se ve el contexto ocupado.
- **Chats anteriores**: la barra lateral muestra también los de la app de Claude y la terminal, y se pueden
  continuar. Se buscan por título o carpeta, se agrupan, se filtran, se fijan y se eliminan.
- **Uso del plan y contexto**: un anillo con lo gastado de los límites de 5 horas y semanal, y una barra con lo
  que ocupa cada chat. Al pulsarlos se ve el detalle.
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
.\target\release\claulite.exe                                # sin carpeta; se puede elegir en la ventana
.\target\release\claulite.exe <carpeta>                      # abre una carpeta concreta
.\target\release\claulite.exe <carpeta> --model sonnet       # con otro modelo
```

- «Intro» envía y «Mayús+Intro» salta de línea.
- No hace falta elegir carpeta: con «Empezar desde cero», el chat recibe una vacía en
  `%LOCALAPPDATA%\claulite\scratch-workspaces`.
- «Nuevo» o «Ctrl+N» empieza un chat en la carpeta actual; el «+» de una carpeta, en esa carpeta.
- «/» muestra los comandos y las skills de Claude Code: «Intro» completa el elegido y otra vez «Intro» lo envía.
- «+» añade archivos, da acceso a otra carpeta o compacta la conversación.
- El modo de permisos empieza en manual en cada chat. «Aceptar ediciones», «Plan» y «Automático» se eligen
  debajo del cuadro de mensaje.
- «Ctrl+Mayús+D» abre los cambios, «Ctrl+Mayús+F» los archivos y «Ctrl+U» el selector de adjuntos.
- «Ctrl+K» va al buscador: «Intro» abre el primer resultado y «Esc» borra la búsqueda.
- Las flechas de la barra de título, o los botones laterales del ratón, recorren los chats vistos desde que
  se abrió la ventana.
- En la lista de chats, el punto verde que late indica que Claude trabaja; el amarillo, que espera tu respuesta; y el
  azul, que ha acabado y aún no lo has visto. Con la barra lateral oculta, el punto sale junto a su botón.
- Cuando un chat acaba sin estar a la vista, se cierra su proceso para liberar memoria, junto con lo que Claude dejara
  en marcha en él, como un servidor de pruebas. El próximo mensaje lo vuelve a abrir. Cerrar la ventana detiene todos.
- El uso se consulta al abrir la ventana, después de cada respuesta y al volver a ella si han pasado
  más de 5 minutos. El contexto de un chat guardado se calcula al abrirlo. Ninguna de las dos cosas gasta límite.
- Un chat abierto en otro programa se continúa en una copia, para no estropear el original.
- Los chats cuya carpeta se movió o se borró van en «Carpeta no encontrada», plegado al final de la lista. Se
  pueden leer y eliminar; para continuarlos hay que elegirles otra carpeta. Si la suya vuelve a su sitio, el chat
  también.
- Si el trabajo es de otra carpeta, Claude puede proponer mover el chat a ella. Siempre se pregunta, también en
  «Automático», y el cambio se hace al acabar la respuesta. A mano: «⋯» › «Mover a otra carpeta…». Los archivos no
  se mueven, y el chat se guarda como cuando lo mueve la app de Claude.

## Privacidad

- La aplicación no envía datos por su cuenta: toda la comunicación con Anthropic la hace Claude Code.
- Los chats se leen de la carpeta de Claude Code (`~/.claude/projects`, o la que indique
  `CLAUDE_CONFIG_DIR`) y no se copian a otro sitio.
- Las preferencias se guardan en `%APPDATA%\claulite\settings.json`: modelo, esfuerzo, orden de la lista y
  chats fijados.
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
cargo test -p claulite-core                  # no compila GPUI
cargo test -p claulite-core -- --ignored     # con la cuenta real, sin gastar límite
```

## Límites conocidos

- Aunque el modo sea el manual, Claude Code no pregunta por lo que ya permitan las reglas de su
  configuración ni por las acciones de solo lectura.
- Un solo chat a la vez: para cambiar hay que esperar a que Claude termine o detenerlo.
- De un chat largo se muestran las últimas 400 entradas. No se distinguen los fijados ni los archivados de
  la app de Claude.
- El buscador mira el título y la carpeta, no el contenido de los chats.
- El formato de los chats guardados es interno de Claude Code, y la consulta del uso es experimental:
  ambos pueden cambiar con una versión nueva.
- Sin un chat en marcha, consultar el uso o el contexto abre `claude` durante unos segundos.
- No incluye terminal ni navegador: «Terminal del sistema» abre la de Windows en la carpeta del chat.
- No funciona con sesiones en la nube, por SSH ni de Remote Control.

## Licencia

[MIT](LICENSE).
