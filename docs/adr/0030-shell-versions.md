# 0030 — La extensión admite GNOME Shell 46 a 50

**Estado:** Aceptada · 2026-11-29 · Amplía el entorno objetivo del [plan](../PLAN.md) (solo GNOME 46)

## Contexto

La extensión declaraba una sola versión, la 46 de Ubuntu 24.04 y Zorin OS 18. GNOME Shell no carga una extensión en una versión que su `metadata.json` no nombre, así que no funcionaba en Ubuntu 26.04 (GNOME 50), ni en Fedora, ni en ninguna distribución más nueva.

En el equipo de desarrollo solo hay GNOME 46, y declarar una versión sin haberla probado es prometer algo que no se sabe.

## Decisión

**La extensión declara las versiones 46, 47, 48, 49 y 50**, las que se probaron, con un solo código para todas.

**Cómo se probó:** en contenedores con el GNOME Shell de cada versión, sin pantalla (`--headless` con un monitor virtual), con el daemon de desarrollo leyendo la fixture del equipo de referencia:

| GNOME Shell | Imagen |
|---|---|
| 46.0 | Ubuntu 24.04 |
| 47.10 | Fedora 41 |
| 48.8 | Fedora 42 |
| 49.0 | Ubuntu 25.10 |
| 50.1 | Ubuntu 26.04 |

En cada una: la extensión carga y queda activa, la barra muestra los valores, el menú se abre con sus filas y sus barras, las preferencias se abren, y desactivarla y volverla a activar no deja errores en el registro del shell.

**Un solo cambio de código:** la app instalada se busca en la lista de aplicaciones del propio shell (`Shell.AppSystem`) en vez de con `Gio.DesktopAppInfo`, que en las versiones nuevas de GLib vive en otro espacio de nombres (`GioUnix`) y dejaba un aviso en el registro de GNOME 50.

**El paquete `gnome-shell-extension-hwpulse`** pide un GNOME Shell entre la versión más vieja y la más nueva que declara `metadata.json` ([ADR 0028](0028-packages.md)).

**Una versión nueva de GNOME se agrega después de probarla**, no antes: se repite la prueba y, si pasa, se añade su número.

## Consecuencias

- La extensión se puede instalar en Ubuntu 24.04 a 26.04 y Zorin OS 18, y enviarse a extensions.gnome.org para esas cinco versiones.
- En Fedora y otras distribuciones sin `.deb` la extensión carga, pero el daemon todavía no tiene paquete: hay que compilarlo.
- La app y el daemon no cambian: su mínimo sigue siendo GTK 4.14 y libadwaita 1.5 ([ADR 0001](0001-rust-gtk4.md)). Los paquetes compilados en Ubuntu 24.04 se instalan también en Ubuntu 26.04.
- Límites de la prueba:
  - Los contenedores no tienen GPU, sesión de escritorio ni la app instalada. Las filas del menú solo informaban y no se probó abrir la app desde ellas; eso se probó en GNOME 46, en el equipo de referencia.
  - En los contenedores el shell no tradujo ningún texto, tampoco los de un dominio de prueba, así que las traducciones solo están comprobadas en GNOME 46. Usan la misma función (`gettext` de la extensión) en todas las versiones.
  - No se probó el panel de otras distribuciones (el de Zorin sí, en la 46) ni pantallas con escala fraccionaria en las versiones nuevas.

## Alternativas descartadas

- **Declarar solo la 46:** deja fuera a la versión LTS actual de Ubuntu.
- **Declarar también versiones futuras:** la interfaz de las extensiones cambia en cada versión de GNOME; una extensión que dice funcionar y falla es peor que una que no se ofrece.
- **Una rama por versión de GNOME:** no hace falta mientras el mismo código funcione en todas.
