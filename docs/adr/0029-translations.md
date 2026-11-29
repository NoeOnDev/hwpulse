# 0029 — Textos en inglés en el código y traducciones aparte

**Estado:** Aceptada · 2026-11-29 · Cambia la convención de idioma de [ARCHITECTURE.md](../ARCHITECTURE.md) (los textos de la interfaz estaban en español en el código)

## Contexto

Todos los textos de la interfaz estaban escritos en español dentro del código: los nombres de las métricas y sus valores en los proveedores, las alertas en el daemon, la app y la extensión. El cliente de terminal mezclaba inglés (encabezados, errores) y español (nombres de las métricas).

Para publicar hace falta que alguien que no habla español pueda usarlo, y que agregar otro idioma no toque el código.

En los equipos de destino no están las herramientas de GNU gettext (`xgettext`, `msgfmt`) si no se instalan, y el `xgettext` de Ubuntu 24.04 no lee Rust.

## Decisión

**El código lleva el texto en inglés; las traducciones van en archivos PO**, el formato que conocen los traductores y sus herramientas. La primera es el español (`es`, con la redacción de México), que conserva los textos que ya había.

### Rust: el crate `hwpulse-i18n`

- **El catálogo va dentro del binario.** El script de compilación del crate lee `po/*.po` y genera una tabla ordenada por idioma; buscar un texto es una búsqueda binaria que no reserva memoria ni lee archivos. No hay `.mo`, ni `libintl`, ni dependencias nuevas, y no hace falta gettext para compilar.
- **Funciones:** `tr` (un texto), `trf` (con valores: `{}` o `{0}` para cambiar el orden), `trn` y `trnf` (plurales), `trc` (el mismo texto en inglés con dos sentidos) y `mark` (para tablas y constantes, que se traducen al mostrarse).
- **El idioma se elige al arrancar** (`init`), del entorno y como lo hace gettext: `LANGUAGE`, o si no `LC_ALL`, `LC_MESSAGES` o `LANG`. Sin catálogo para ese idioma, o sin llamar a `init` (las pruebas), el texto es el inglés del código.
- **El daemon traduce lo que sirve.** Los nombres de las métricas, sus valores de texto y las alertas salen ya traducidos al idioma de la sesión; la app, la terminal y la extensión los muestran tal cual y no comparan contra ellos (para eso están los ids y los estados sin traducir, como `suspended`).
- **Una prueba hace de `xgettext`** (`crates/hwpulse-i18n/tests/catalog.rs`): busca en el código las llamadas a esas funciones y falla si a un catálogo le falta un texto o le sobra uno que ya nadie usa. Por eso su primer argumento es siempre un literal.

`hwpulse-i18n` solo lee variables de entorno. `hwpulse-core` sigue sin texto traducible y sin depender de él; `hwpulse-privd` tampoco lo usa, porque no muestra nada.

### Extensión: gettext de GNOME

- La extensión usa el gettext de GNOME Shell (`gettext-domain` en `metadata.json`), que es lo que esperan extensions.gnome.org y sus traductores. Su catálogo es `extension/po/es.po`.
- `format.js` y `dbus.js` se comparten entre el shell, las preferencias y las pruebas en Node, así que no importan nada de GNOME: reciben el traductor con una función al activarse la extensión y al abrirse las preferencias.
- **El `.mo` se compila al empaquetar** (`scripts/extension-locale.sh`, con `msgfmt`). Sin gettext instalado, la instalación de desarrollo y el shell anidado funcionan en inglés y lo avisan; los paquetes no se arman.
- **Una prueba en Node** revisa lo mismo que la de Rust: textos sin traducir y traducciones sin usar.

### Lo que no se traduce

Identificadores de métricas, unidades (°C, W, GiB), nombres de productos, la salida para otros programas (CSV, JSON), los registros (`tracing`, siempre en inglés) y la ayuda de `hwpulse --help`, que genera `clap`.

## Consecuencias

- Con el sistema en español, todo se ve como antes; en cualquier otro idioma, en inglés.
- Un idioma nuevo es un archivo `po/<idioma>.po` en el crate y otro en `extension/po/`, sin cambios en el código. Si sus plurales no son como los del inglés o el español, se agrega su regla en `plural_form`.
- Los clientes dependen ahora de `core`, `proto` e `i18n` (antes, de los dos primeros).
- Los nombres de las métricas dependen del idioma con el que arrancó el daemon: tras cambiar el idioma de la sesión hay que reiniciarla, como con cualquier otro programa.
- Un historial exportado lleva los nombres en el idioma del daemon; los ids no cambian.
- Las pruebas comparan contra el inglés.

## Alternativas descartadas

- **`gettext-rs` con archivos `.mo`:** lo habitual en apps de GTK, pero agrega una dependencia con código C, archivos en `/usr/share/locale` que habría que repartir entre los paquetes ([ADR 0028](0028-packages.md)) y una lectura de disco al arrancar cada proceso.
- **Fluent o `rust-i18n`:** más expresivos, pero con formatos que las plataformas de traducción de GNOME no usan y con varias dependencias de compilación.
- **Que cada cliente traduzca los nombres que manda el daemon:** los nombres con partes variables (el de un periférico, el número de un núcleo) no se pueden traducir fuera de quien los arma.
- **El mismo catálogo incrustado para la extensión:** funcionaría, pero se aparta de lo que revisan en extensions.gnome.org.
