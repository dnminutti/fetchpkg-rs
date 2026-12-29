# FetchPkg para Linux y Windows

Descarga paquetes oficiales de PlayStation desde los servidores de Sony, une sus piezas en un solo
`.pkg` y verifica el resultado. Es un fork en Rust de
[drakmor/fetchpkg-gui](https://github.com/drakmor/fetchpkg-gui); la versión original en C# está en
[`csharp/`](csharp/README.md).

![Ventana principal](docs/01-inicio.png)

- [Instalación](#instalación)
- [Cómo usarlo](#cómo-usarlo)
- [Opciones](#opciones)
- [Problemas frecuentes](#problemas-frecuentes)
- [Compatibilidad](#compatibilidad)
- [Desarrollo](#desarrollo)

## Instalación

### Linux

```sh
./install.sh               # solo para tu usuario, sin root; lo añade al menú
./install.sh --uninstall   # lo desinstala
```

Instala `dist/fetchpkg-gui` si existe; si no, lo compila (necesita Rust 1.92 o posterior). También
puedes ejecutar ese archivo directamente, sin instalar nada.

### Windows 10 y 11 (64 bits)

1. En [Actions](https://github.com/dnminutti/fetchpkg-rs/actions/workflows/rust.yml), abre la última
   ejecución correcta y descarga `fetchpkg-gui-windows-x64` (hay que iniciar sesión en GitHub).
2. Descomprímelo y abre `fetchpkg-gui.exe`.

Si tu `.zip` incluye `WebView2Loader.dll`, déjalo junto al `.exe`: esa variante no arranca sin él.

No necesita instalación ni .NET. El programa no está firmado, así que Windows puede mostrar un aviso la
primera vez.

![Una descarga con la versión de Windows, ejecutada en Wine](docs/08-windows.png)

> En cada cambio, GitHub prueba en Windows el motor de descargas y el navegador integrado. La ventana
> principal solo se ha probado en Wine.

## Cómo usarlo

Al abrir el programa aparece una guía rápida. Marca **No volver a mostrar** si no quieres verla más; el
botón **Guía**, abajo a la derecha, la vuelve a abrir.

![Guía rápida](docs/09-guia.png)

Los paquetes `DEMO` de las capturas son archivos de prueba servidos localmente, no juegos reales.

### 1. Elige la carpeta de destino

Escríbela en **Output folder** o pulsa **Browse…**. Comprueba que haya espacio para el paquete completo.

### 2. Busca la actualización

Pulsa **PROSPEROPatches…**, escribe el código del juego (`PPSAxxxxx`) o su nombre y pulsa **Search**.

![Navegador integrado con la página de un juego, mientras carga sus parches](docs/02-navegador.png)

Cuando cargue la lista de parches, abre la versión que quieras y haz clic en su enlace **JSON** o
**SC**. El enlace pasa solo a la cola.

También puedes pulsar **Find download links** para ver todos los enlaces útiles de la página, marcar
los que quieras y pulsar **Add selected**:

![Selector de enlaces sobre una página de demostración](docs/03-selector.png)

Para volver a la cola, cierra la ventana del navegador o cambia a la ventana principal.

> El sitio muestra anuncios que pueden parecer botones de descarga. Usa solo los enlaces JSON o SC.

### 3. O pega el enlace a mano

Pega uno o varios enlaces en **Manifest or PKG URL** y pulsa **Enter** o **Add**.

| Enlace | ¿Sirve? |
| --- | --- |
| `https://sgst.prod.dl.playstation.net/…/app/info/…/….json` | Sí |
| `https://sgst.prod.dl.playstation.net/…/app/info/…/…_sc.pkg` | Sí, se convierte en su JSON |
| `https://sgst.prod.dl.playstation.net/…/app/pkg/…_0.pkg` | No, es solo una pieza |
| `https://www.prosperopatches.com/PPSAxxxxx` | No, es una página; ábrela con **PROSPEROPatches…** |

![Cola con tres paquetes añadidos](docs/04-cola.png)

### 4. Inicia la descarga

Los enlaces de PS5 necesitan **Ignore SSL errors (unsafe)**, que viene marcado
([por qué](#error-de-certificado)). Pulsa **Start all**, o selecciona filas y pulsa **Start selected**. Se descargan de una en una.

![Una descarga completada, otra en curso y otra en espera](docs/05-descargando.png)

- **Pause**, **Resume** y **Cancel** actúan sobre las filas seleccionadas.
- Ctrl y Mayús permiten seleccionar varias filas.
- **Remove** quita la fila de la lista.

### 5. Recoge el archivo

Cuando el estado sea **Completed**, las piezas ya están unidas en un solo `.pkg`. Haz doble clic en la
fila, o pulsa **Open folder**, para ver el archivo.

![Todas las descargas completadas](docs/06-completado.png)

El programa solo descarga: no instala paquetes, no los descifra ni evita licencias.

### Continuar una descarga interrumpida

Vuelve a añadir el mismo enlace con la misma carpeta de destino e iníciala. No borres el archivo
`.fetchpkg.state.json` que está junto al `.pkg`: guarda el progreso y desaparece al terminar.

## Opciones

| Opción | Para qué sirve | Valor inicial |
| --- | --- | --- |
| **Connections** | Conexiones simultáneas; más no siempre es más rápido | 8 |
| **Segment MiB** | Tamaño de cada parte que se pide al servidor | 16 |
| **Sparse files** | Ocupa disco a medida que descarga, en vez de reservarlo todo al inicio | Sí |
| **Verify piece hashes** | Comprueba cada pieza y vuelve a descargar las dañadas | Sí |
| **Ignore SSL errors (unsafe)** | No comprueba los certificados, tampoco en el navegador integrado | Sí |
| **Proxy** | Dirección `http://` o `socks5://` | Vacío |

Se guardan en `~/.config/fetchpkg-gui/settings.json` o, en Windows, en
`%APPDATA%\fetchpkg-gui\settings.json`.

## Problemas frecuentes

### «Link not added»

El enlace no es de un paquete completo. Suele pasar al pegar la dirección de la página del juego en
vez del enlace JSON o SC.

![Aviso de enlace no válido](docs/07-enlace-rechazado.png)

### Error de certificado

Sony firma `sgst.prod.dl.playstation.net` con una autoridad privada que ningún sistema reconoce. Marca
**Ignore SSL errors (unsafe)**, si lo habías desmarcado, y vuelve a iniciar la descarga. Con esa opción
nada demuestra que el servidor sea de Sony, así que úsala solo en una red de confianza.

### El sitio se abre en mi navegador habitual

Falta el componente que muestra la web. Copia el enlace JSON o SC y pégalo en el programa, o instálalo.
En Windows es
[Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). En Linux es
WebKitGTK:

| Distribución | Paquete |
| --- | --- |
| Arch | `webkit2gtk-4.1` |
| Debian, Ubuntu | `libwebkit2gtk-4.1-0` |
| Fedora | `webkit2gtk4.1` |
| openSUSE | `libwebkit2gtk-4_1-0` |

### «Browse…» no abre nada

En Linux hace falta un portal de escritorio XDG o `zenity`. Mientras tanto, escribe la ruta de la carpeta.

### Otro error

Pasa el ratón sobre la columna **Details** para leer el mensaje completo.

## Compatibilidad

En Linux funciona con glibc 2.17 o posterior, en X11 y Wayland, y necesita las bibliotecas habituales de
cualquier escritorio. En ambos sistemas hace falta OpenGL.

En distribuciones con musl (Alpine, Void musl) y en NixOS, compílalo allí con `cargo build --release`.
No se ha probado en ellas.

## Desarrollo

```sh
cargo run
cargo test    # incluye descargas reales desde un servidor local

./build-portable.sh   # dist/fetchpkg-gui, para cualquier Linux con glibc
./build-windows.sh    # dist/fetchpkg-gui-windows-x64.zip, desde Linux con MinGW
```

En Windows, `cargo build --release` con las herramientas de Visual C++ genera un `.exe` que no necesita
la DLL.

`.github/workflows/rust.yml` ejecuta las pruebas en Linux y Windows, y prueba el navegador integrado de
Windows con `ci/windows_browser.py` y un sitio de demostración local.

Lo que depende del sistema está en `src/disk.rs`, `src/browser/linux.rs` y `src/browser/windows.rs`.

En Wine falla la prueba `resumes_after_cancel`, porque ignora los archivos dispersos, y el navegador
integrado no carga páginas. En Windows funcionan ambos.

## Licencia

GPL-3.0-or-later, como el proyecto original.
