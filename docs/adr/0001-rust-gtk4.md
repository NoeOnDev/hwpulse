# 0001 — Rust para los procesos y GTK4 + libadwaita para la app

**Estado:** Aceptada · 2026-11-27

## Contexto

El daemon corre siempre, así que su consumo de CPU y memoria debe ser mínimo. El servicio de sistema tiene privilegios, así que debe ser seguro frente a errores de memoria. La app debe integrarse con GNOME.

## Decisión

- **Rust** para `hwpulsed`, `hwpulse-privd`, `hwpulse-cli` y `hwpulse-app`.
- **GTK4 + libadwaita** con gtk-rs (`gtk4` 0.11 con la feature `gnome_46`, `libadwaita` 0.9 con `v1_5`), limitado a la API de GTK 4.14 y libadwaita 1.5 de Ubuntu 24.04.
- **GJS** para la extensión, porque GNOME Shell no admite otro lenguaje.

## Consecuencias

- Consumo cercano a C (unos pocos MB de RAM) con seguridad de memoria garantizada al compilar.
- Curva de aprendizaje mayor que Go; compensa en el servicio con privilegios.
- Al actualizar Zorin a una versión de GNOME más nueva se podrá subir la feature (`gnome_47`, …) sin cambiar de librería.
