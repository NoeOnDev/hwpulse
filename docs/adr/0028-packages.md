# 0028 — Un paquete por componente y versiones publicadas

**Estado:** Aceptada · 2026-11-29 · Reemplaza el paquete único de la Fase 4 del [plan](../PLAN.md)

## Contexto

HwPulse se instalaba con un solo `.deb` que traía todo: el daemon, el servicio con privilegios, el cliente de terminal, la app y la extensión. Eso obligaba a:

- instalar GTK, libadwaita y PipeWire para usar solo `hwpulse` en una terminal;
- instalar la app para tener solo el indicador de la barra, o al revés;
- aceptar el servicio con privilegios y la regla udev de los periféricos aunque no se quisieran.

Además no había nada que descargar: la única forma de instalar era compilar con Rust y `cargo-deb`.

`cargo-deb` arma un paquete por crate y toma la descripción corta del crate. No sabe hacer un paquete sin crate (la extensión), ni uno para todas las arquitecturas, ni poner la versión de un paquete en las dependencias de otro.

## Decisión

**Seis paquetes**, cada uno con lo suyo:

| Paquete | Contenido | Necesita |
|---|---|---|
| `hwpulse-daemon` | `hwpulsed`, su unidad de usuario, su activación por D-Bus y la regla udev de los periféricos Logitech | — |
| `hwpulse-privd` | El servicio con privilegios, su unidad, su política de D-Bus y su usuario de sistema | — (lo recomienda `hwpulse-daemon`) |
| `hwpulse-cli` | El comando `hwpulse` | `hwpulse-daemon` de la misma versión |
| `hwpulse-app` | La app, su `.desktop`, sus ajustes y los iconos de los componentes | `hwpulse-daemon` de la misma versión |
| `gnome-shell-extension-hwpulse` | La extensión con sus traducciones y sus ajustes (arquitectura `all`) | `hwpulse-daemon` y un GNOME Shell de las versiones que declara |
| `hwpulse` | Nada: instala los otros cinco | Los cinco, de la misma versión |

- **El daemon es lo único común.** Los tres clientes hablan con él por D-Bus ([ADR 0002](0002-dbus-subscriptions.md)); ninguno necesita a otro cliente.
- **Los clientes en Rust piden la misma versión del daemon.** Comparten el contrato de `hwpulse-proto` y se publican juntos; así no hay combinaciones sin probar.
- **La extensión pide un daemon igual o más nuevo**, porque también se instala desde extensions.gnome.org, por su cuenta.
- **El servicio con privilegios es opcional de verdad:** `apt install --no-install-recommends hwpulse-daemon` lo deja fuera, y el daemon funciona sin él ([ADR 0003](0003-privilege-model.md)).
- **Los iconos de los componentes van también con la app** (`/usr/share/hwpulse/icons`), que antes los tomaba de la carpeta de la extensión.

**`scripts/build-deb.sh` arma los paquetes con `dpkg-deb`.** Prepara la carpeta de cada uno y llena su archivo de control desde una plantilla (`packaging/debian/<paquete>/control`): la versión sale de `Cargo.toml`, las bibliotecas de `dpkg-shlibdeps` y el GNOME Shell más nuevo admitido, de `metadata.json`. `cargo-deb` deja de usarse.

**La extensión sola** se empaqueta con `scripts/pack-extension.sh`, en el zip que aceptan extensions.gnome.org y `gnome-extensions install`.

**Versiones publicadas:** una etiqueta `v<versión>` en GitHub lanza un flujo que compila en Ubuntu 24.04, arma los seis paquetes y el zip, calcula sus sumas SHA-256 y los adjunta a un borrador de versión. El borrador se publica a mano, con sus notas.

## Consecuencias

- Instalar todo sigue siendo un solo comando (`apt install ./hwpulse_*.deb` junto con los demás archivos, o el paquete `hwpulse` desde un repositorio).
- `apt install hwpulse-cli` no trae GTK; `apt install gnome-shell-extension-hwpulse` no trae la app.
- Sin la app, las filas del menú de la barra solo informan, como ya hacían ([ADR 0025](0025-menu-rows.md)).
- Compilar los paquetes necesita `dpkg-dev` y `gettext`, y ya no `cargo-deb`.
- Quien tenga el paquete único anterior (solo el equipo de desarrollo) lo quita antes de instalar los nuevos: sus archivos pasan a otros paquetes.

## Alternativas descartadas

- **Seguir con `cargo-deb`, con variantes:** no cubre un paquete `all`, y la extensión y el paquete que instala todo llevarían la descripción del daemon.
- **Un paquete fuente de Debian (`debian/rules`, `dh`):** es lo que pediría un repositorio oficial, pero compila sin red y con las crates del propio Debian. Queda para cuando una distribución lo quiera empaquetar.
- **Flatpak para todo:** sirve para la app, pero ni el daemon con su unidad de usuario, ni el servicio de sistema, ni la extensión viven dentro de un Flatpak.
- **Dependencias por una interfaz virtual (`hwpulse-daemon-api-1`):** evita escribir versiones, pero no distingue un daemon que todavía no tiene un método agregado después.
