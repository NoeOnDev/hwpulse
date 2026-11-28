# Cómo trabajar en HwPulse

## Requisitos

```bash
sudo apt install rustup libgtk-4-dev libadwaita-1-dev libudev-dev libpipewire-0.3-dev libclang-dev
```

La versión de Rust está fijada en `rust-toolchain.toml`. La primera vez que ejecutes `cargo` dentro del proyecto, `rustup` descarga esa versión con sus componentes automáticamente.

## Antes de cada commit

```bash
scripts/check.sh
```

Ejecuta, en orden: formato (`cargo fmt --check`), lints (`cargo lint`, que trata los warnings como errores), pruebas (`cargo t`) y, si está instalado, `cargo deny check`. Para que se ejecute solo en cada commit:

```bash
scripts/install-hooks.sh
```

## Commits

Formato [Conventional Commits](https://www.conventionalcommits.org/es/): `tipo(ámbito): descripción`.

- Tipos: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `chore`.
- Ámbitos: `core`, `proto`, `providers`, `daemon`, `privd`, `cli`, `app`, `extension`, `packaging`.
- Ejemplo: `feat(providers): read coretemp package and core temperatures`.

## Probar y medir el daemon

```bash
scripts/dev-install.sh
```

Instala los binarios en `~/.local/bin` y registra el daemon en systemd y D-Bus para tu usuario, sin sudo. Para quitarlo: `scripts/dev-install.sh --uninstall`.

```bash
scripts/measure.sh 60 'cpu.*' 'gpu.*'
```

Mide durante 60 s la CPU, los despertares y la memoria del daemon mientras hay una suscripción a esas métricas. Sin patrones mide el daemon en reposo. Cada fase debe cumplir el presupuesto del [ADR 0004](docs/adr/0004-performance-rules.md).

## Desarrollar la extensión

`scripts/dev-install.sh` enlaza `extension/hwpulse@hwpulse.dev` a tus extensiones de GNOME, así que cada cambio se aplica al recargar GNOME Shell (Alt+F2, `r`, Enter en X11). Los errores aparecen en:

```bash
journalctl --user -f -o cat _COMM=gnome-shell
```

Para probarla sin tocar tu sesión, ni recargarla, ni cambiar tus ajustes, ábrela en un GNOME Shell anidado, que aparece como una ventana:

```bash
scripts/nested-shell.sh
```

Esa ventana tiene su propio bus de sesión con un daemon de desarrollo, su propia configuración, su propia caché y su propio directorio de ejecución (también para los servicios que arranca, como dconf o el bus de accesibilidad, que así no pisan los de tu sesión) y una copia de la extensión del repositorio, que se activa sola. Arranca como un GNOME estándar, sin las extensiones ni el aspecto de tu sesión, así que también sirve para comprobar que HwPulse funciona fuera de tu distribución. Las filas del menú abren la app de desarrollo. Todo se borra al cerrar la ventana; si GNOME Shell falla, la carpeta con los registros se conserva y el script dice dónde está. Opciones:

- `--size 1280x400`: una pantalla baja, para comprobar que el menú se desplaza.
- `--sysroot fixtures/synthetic-amd-desktop`: lee el hardware de una fixture en vez del equipo; con una copia en la que `power/runtime_status` diga `suspended` se ve una GPU en reposo.

GNOME Shell no recarga el código de una extensión ya cargada: tras cada cambio, cierra la ventana y vuelve a lanzar el script. Funciona en GNOME 46; desde GNOME 47 la opción `--nested` se llama `--devkit`.

La lógica pura (formato de valores, patrones, avisos) vive en `format.js` y se prueba con `node --test 'extension/tests/*.test.mjs'`, que también ejecuta `scripts/check.sh`.

## Desarrollar la app

```bash
cargo run -p hwpulse-app
```

Necesita el daemon instalado (`scripts/dev-install.sh`) o en marcha. `hwpulse-app --page=cpu` (o `gpu`, `power`, `procesos`…) abre directamente esa página, también si la app ya está abierta; `HWPULSE_PAGE=cpu` hace lo mismo. Útil para revisar o capturar una en concreto.

## Construir el paquete

```bash
cargo install --locked cargo-deb
```

```bash
scripts/build-deb.sh
```

Genera `target/debian/hwpulse_<versión>_amd64.deb` con todos los componentes. Antes de instalarlo, quita la instalación de desarrollo (`scripts/dev-install.sh --uninstall`): los archivos de tu usuario tienen prioridad sobre los del sistema. Para revisar el servicio con privilegios sin D-Bus:

```bash
sudo /usr/libexec/hwpulse/hwpulse-privd --dump
```

## Pruebas con datos reales

Los proveedores se prueban contra copias de `/sys` y `/proc` del equipo real, guardadas en `fixtures/<equipo>/`. Para capturar o actualizar las de este equipo:

```bash
scripts/capture-fixtures.sh
```

El script **anonimiza** números de serie, UUID y direcciones MAC antes de guardarlos. Nunca se suben capturas sin anonimizar (`fixtures/**/raw/` está en `.gitignore`).

Para hardware que no se tiene a mano se admite una **fixture sintética**, escrita a partir de la documentación del kernel y marcada como tal en su `MANIFEST` (por ejemplo `fixtures/synthetic-amd-desktop/`, ADR 0009). Si tienes ese hardware, una captura real con `scripts/capture-fixtures.sh` es la mejor contribución.

## Reglas de código

Ver [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (capas, dependencias y convenciones) y [docs/adr/0004-performance-rules.md](docs/adr/0004-performance-rules.md) (rendimiento).
