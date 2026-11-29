# 0016 — A qué aplicación pertenece cada proceso

**Estado:** Reemplazada por el [ADR 0024](0024-gpu-processes-only.md) · 2026-11-28 · Amplía el [ADR 0012](0012-processes.md) (`GetProcesses`)

## Contexto

La página Procesos elegía el icono comparando el nombre del proceso con los ejecutables y los ids de los archivos `.desktop`. Solo acertaba cuando el proceso se llamaba como su aplicación. En el equipo de referencia, 54 de 454 procesos tenían icono, y se quedaban con el genérico:

- los procesos auxiliares con nombre propio (`Web Content`, `chrome_crashpad_handler`);
- los intérpretes (`python3`, `java`) y los snaps cuyo ejecutable no se llama como su archivo `.desktop`;
- todo lo que una aplicación lanza (un compilador desde la terminal de un editor).

Además, una entrada oculta podía ganarle a la visible (`gnome-software` recibía la de `gnome-software-local-file-fwupd`).

## Decisión

**El daemon dice de quién es cada proceso; la app decide el icono.** `GetProcesses` agrega dos campos por proceso:

- **El proceso padre** (campo 4 de `/proc/<pid>/stat`, que ya se leía).
- **La aplicación de su unidad de systemd**, de `/proc/<pid>/cgroup`. Los escritorios arrancan cada aplicación en una unidad con su nombre y sus auxiliares se quedan en ella:
  - `app[-<lanzador>]-<id>-<aleatorio>.scope` y `app[-<lanzador>]-<id>[@<aleatorio>].service` (GNOME, KDE, Flatpak). El lanzador es opcional y no se distingue del nombre, así que se envía `gnome-org.gnome.Nautilus` y el cliente prueba el nombre entero y lo que sigue al primer guion.
  - `snap.<paquete>.<app>-<uuid>.scope` → `<paquete>_<app>`, el nombre del `.desktop` del snap.
  - `dbus-<bus>-<nombre>@<n>.service` (activación por D-Bus) → `<nombre>`.
  - Cualquier otro servicio del grupo de aplicaciones (`app.slice`) → su nombre (`gnome-terminal-server.service` → `gnome-terminal-server`).
  - Nada más nombra una aplicación (cadena vacía): los demás ámbitos (una pestaña de terminal, una sesión) y los servicios de la propia sesión. El shell del escritorio es uno de ellos, y lo que arranca sin unidad propia se queda en la suya sin ser parte de él.

**Orden en la app**, de la pista más fuerte a la más débil:

1. El proceso se llama como una aplicación **visible en los menús**: es esa aplicación, aunque se haya lanzado desde la terminal de otra. Si varias reclaman el nombre, gana la que lo tiene como ejecutable o id frente a la que solo lo sugiere (la primera palabra de su id), y después la de id más corto: `brave-browser` antes que una web app instalada desde él (`brave-<id>-Default`). Antes ganaba la primera de la lista, que es arbitraria.
2. Es una **herramienta conocida** de línea de órdenes, de las que no tienen aplicación instalada: `python3`, `php`, `node`, `go`, `java`, `cargo`, `dockerd`, `mysqld`, `postgres`, `ffmpeg`, un intérprete de órdenes… Se reconoce por la primera palabra del nombre, sin el número de versión (`php-fpm8.4`, `npm exec …`).
3. Su unidad pertenece a una aplicación: es un auxiliar suyo, o algo que se ejecuta desde ella.
4. Se llama como una aplicación oculta (un intérprete, un servicio).
5. Lo de los puntos 1, 3 y 4 para su ancestro más cercano **dentro de la misma unidad**: cubre los auxiliares de un navegador lanzado desde una pestaña de terminal, que tienen nombre propio y comparten la unidad de la pestaña. De una herramienta no se hereda: lo que ejecuta un intérprete de órdenes no es parte de él.
6. Icono genérico.

**Lo que el proceso es va antes que de quién es.** Un `php` que lanza un editor es PHP, no un auxiliar del editor; solo lo que no tiene identidad propia (`MainThread`, un `chrome_crashpad_handler`) muestra la aplicación bajo la que corre.

**A todo color lo que el proceso es** (casos 1, 2 y 4). Lo que solo corre bajo una aplicación (casos 3 y 5) lleva su icono atenuado, igual que el genérico: se ve de quién es cada proceso sin que 140 procesos de un editor parezcan 140 aplicaciones.

**Iconos de las herramientas.** Once iconos simbólicos propios de la app (`hwpulse-tool-*`), que se instalan en el tema de iconos del sistema (`/usr/share/icons/hicolor`); la terminal sale del tema. Son los logos de cada proyecto tal como los dibuja Simple Icons. Su origen, la licencia que cada uno declara y el aviso de marcas están en [`crates/hwpulse-app/icons/CREDITS.md`](../../crates/hwpulse-app/icons/CREDITS.md), que también va en el paquete. La app comprueba que cada icono existe antes de usarlo: si falta, muestra el genérico.

## Consecuencias

- En el equipo de referencia pasan a tener icono unos 180 de 454 procesos (antes 54), casi todos los nuevos por su unidad.
- En ese equipo (sesión X11 de Zorin) las aplicaciones que arranca GNOME Shell no siempre reciben una unidad propia y se quedan en la del shell: para ellas sigue valiendo el nombre, y sus auxiliares heredan del proceso padre.
- `ProcessInfo` en D-Bus gana dos campos (`a(ussdtdddt)` → `a(ussdtdddtus)`). Los clientes son los de este repositorio y se actualizan a la vez; el paquete reinicia el daemon al actualizar.
- Coste: una lectura de `/proc/<pid>/cgroup` en las dos primeras apariciones de cada proceso, y ninguna después. Se lee dos veces porque el lanzador mueve el proceso a su unidad justo después de crearlo, y un escaneo puede verlo antes. Solo mientras la página Procesos está abierta, como el resto del escaneo.
- Con cgroup v1 puro, o con `--sysroot` sobre un fixture sin `cgroup`, el campo va vacío y se usa solo el nombre, como antes.
- Lo que se ejecuta desde la terminal integrada de una aplicación lleva el icono (atenuado) de esa aplicación. Las terminales que crean una unidad por pestaña (GNOME Terminal) no: ahí cada proceso vale por su nombre.

- Los logos de las herramientas son de terceros y no todos declaran una licencia (ver `CREDITS.md`): PHP y Rust son CC-BY-SA-4.0, OpenJDK es BSD-3-Clause y los demás se rigen por las normas de marca de su dueño. Se usan solo para identificar a cada herramienta. Retirar uno es borrar su archivo.

## Alternativas descartadas

- **Iconos de tipo de archivo del tema** (`text-x-python`…): no hay que incluir nada, pero el tema de referencia no trae PHP, Node, Docker ni bases de datos, y son de otro estilo (una hoja con el logo).
- **Glifos genéricos por categoría** (intérprete, contenedor, base de datos): sin logos de terceros, pero `php` y `python` se verían iguales, que es justo lo que el icono debía distinguir. Sigue siendo la salida si algún logo no puede usarse.

- **Que la app lea `/proc`:** los clientes solo hablan con el daemon (ARCHITECTURE.md), y la lista ya viaja por D-Bus.
- **Que el daemon resuelva el icono:** tendría que leer los `.desktop` y el tema de iconos, que es trabajo de la interfaz.
- **La unidad antes que el nombre:** un navegador abierto desde otra aplicación sin unidad propia saldría con el icono de esa aplicación.
- **Heredar del padre sin límite:** todo lo lanzado por GNOME Shell (padre de las aplicaciones) heredaría de él. La herencia se queda dentro de la unidad.
- **`/proc/<pid>/exe` o la ventana del proceso:** `exe` solo se puede leer en los procesos propios y para un intérprete da `python3`; las ventanas no existen para el daemon ni en Wayland.
