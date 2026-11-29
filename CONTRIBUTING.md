# Cómo trabajar en HwPulse

## Requisitos

```bash
sudo apt install rustup libgtk-4-dev libadwaita-1-dev libudev-dev libpipewire-0.3-dev libclang-dev gettext dpkg-dev
```

`gettext` compila las traducciones de la extensión y `dpkg-dev` arma los paquetes; para compilar y probar el código en Rust no hacen falta.

La versión de Rust está fijada en `rust-toolchain.toml`. La primera vez que ejecutes `cargo` dentro del proyecto, `rustup` descarga esa versión con sus componentes automáticamente.

## Antes de cada commit

```bash
scripts/check.sh
```

Ejecuta, en orden: formato (`cargo fmt --check`), lints (`cargo lint`, que trata los warnings como errores), pruebas (`cargo t`, que incluyen las de los catálogos de traducción), los esquemas y las pruebas de la extensión, la sintaxis de los scripts y, si están instalados, `msgfmt` sobre los catálogos y `cargo deny check`. Para que se ejecute solo en cada commit:

```bash
scripts/install-hooks.sh
```

## Commits

Formato [Conventional Commits](https://www.conventionalcommits.org/es/): `tipo(ámbito): descripción`.

- Tipos: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `chore`.
- Ámbitos: `core`, `proto`, `i18n`, `providers`, `daemon`, `privd`, `cli`, `app`, `extension`, `packaging`.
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

`scripts/dev-install.sh` enlaza `extension/hwpulse@noeondev.github.io` a tus extensiones de GNOME, así que cada cambio se aplica al recargar GNOME Shell (Alt+F2, `r`, Enter en X11). Los errores aparecen en:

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

Necesita el daemon instalado (`scripts/dev-install.sh`) o en marcha. `hwpulse-app --page=cpu` (o `gpu`, `power`, `storage`…) abre directamente esa página, también si la app ya está abierta; `HWPULSE_PAGE=cpu` hace lo mismo. Útil para revisar o capturar una en concreto.

## Textos y traducciones

Los textos de la interfaz se escriben en inglés en el código y se traducen en archivos PO ([ADR 0029](docs/adr/0029-translations.md)):

| Dónde | En el código | Catálogo |
|---|---|---|
| Daemon, terminal y app | `tr("Processor")`, `trf("Battery: {}", &[&name])`, `trn(…)`, `mark(…)` de `hwpulse-i18n` | `crates/hwpulse-i18n/po/es.po` |
| Extensión | `_('Open HwPulse')`, `ngettext(…)` | `extension/po/es.po` |

Al agregar o cambiar un texto, agrega o cambia su entrada en el catálogo en español (de México: "mouse", "dar clic", "computadora"). Las pruebas fallan si un texto del código no tiene traducción o si el catálogo conserva uno que ya no se usa, y dicen cuál. El primer argumento de esas funciones tiene que ser un literal: así es como las pruebas encuentran los textos.

Para probar un idioma sin cambiar el del sistema:

```bash
LANGUAGE=en cargo run -p hwpulse-cli -- alerts
```

Un idioma nuevo es un archivo `<idioma>.po` en cada una de las dos carpetas, copiado de `es.po`.

## Construir los paquetes

```bash
scripts/build-deb.sh
```

Genera en `target/debian/` un `.deb` por componente ([ADR 0028](docs/adr/0028-packages.md)): `hwpulse-daemon`, `hwpulse-privd`, `hwpulse-cli`, `hwpulse-app`, `gnome-shell-extension-hwpulse` y `hwpulse`, que instala los demás. Antes de instalarlos, quita la instalación de desarrollo (`scripts/dev-install.sh --uninstall`): los archivos de tu usuario tienen prioridad sobre los del sistema.

```bash
sudo apt install ./target/debian/*.deb
```

Para revisar el servicio con privilegios sin D-Bus:

```bash
sudo /usr/libexec/hwpulse/hwpulse-privd --dump
```

La extensión sola, en el zip que aceptan extensions.gnome.org y `gnome-extensions install`:

```bash
scripts/pack-extension.sh
```

## Publicar una versión

1. Sube la versión en `Cargo.toml` (`[workspace.package]`) y en `metadata.json` de la extensión (`version-name`), y agrega su entrada `<release>` a los metadatos de la app (`packaging/metainfo/`), que es lo que muestran los centros de software; `scripts/check.sh` comprueba que coincidan.
2. Crea y sube la etiqueta `v<versión>`.
3. El flujo `release` compila los paquetes y el zip de la extensión y los deja en un borrador de versión en GitHub, con sus sumas SHA-256. Escribe sus notas y publícalo.
4. Al publicarlo, el flujo `apt-repo` arma el repositorio APT con los paquetes de esa versión y lo despliega en GitHub Pages ([ADR 0032](docs/adr/0032-apt-repository.md)). Unos minutos después, `sudo apt update` ya ofrece la versión nueva.

### El repositorio APT

Se prepara una sola vez. Hacen falta la llave que firma el repositorio y GitHub Pages desplegando desde GitHub Actions.

La llave es solo para esto, sin frase de paso (la usa el flujo) y sin caducidad:

```bash
gpg --batch --passphrase '' --quick-generate-key 'HwPulse APT repository' ed25519 sign never
```

Su parte secreta va al secreto `APT_SIGNING_KEY` del repositorio. Se queda también en tu llavero: guárdala, porque con ella se firman paquetes que otros equipos instalan como root.

```bash
gpg --armor --export-secret-keys 'HwPulse APT repository' | gh secret set APT_SIGNING_KEY --repo NoeOnDev/hwpulse
```

GitHub Pages se activa en Settings → Pages → Source: «GitHub Actions», o con:

```bash
gh api -X POST repos/NoeOnDev/hwpulse/pages -f build_type=workflow
```

El flujo también se puede lanzar a mano, para volver a publicar la última versión:

```bash
gh workflow run apt-repo.yml
```

Para armar el repositorio en tu equipo (necesita `apt-utils` y una llave secreta en tu llavero), en `target/apt-repo/`:

```bash
scripts/build-apt-repo.sh target/debian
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
