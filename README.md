# HwPulse

Monitor de hardware para Linux/GNOME: lo esencial en la barra superior y todo el detalle en una app de escritorio, en tiempo real y sin perjudicar al propio hardware.

> **Estado:** Fase 3 completada. El daemon lee CPU, RAM, disco, NVMe, sensores, iGPU, NVIDIA, batería y periféricos; la extensión los muestra en la barra superior y la app de escritorio, con gráficas e historial. Siguiente: el servicio con privilegios y el paquete `.deb` (Fase 4).

## Probarlo

```bash
scripts/dev-install.sh
```

```bash
hwpulse watch
```

La primera vez hay que recargar GNOME Shell (Alt+F2, `r`, Enter en X11) y activar la extensión:

```bash
gnome-extensions enable hwpulse@hwpulse.dev
```

La app aparece en el menú de aplicaciones como **HwPulse**, y también se abre desde el menú de la barra.

`hwpulse list` muestra todas las métricas, `hwpulse get 'gpu.*'` lee las que coincidan y `hwpulse stats` enseña cuánto cuesta leer cada fuente. El daemon arranca solo la primera vez que un cliente lo necesita.

## Componentes

| Componente | Qué hace |
|---|---|
| `hwpulsed` | Daemon de usuario: lee el hardware y lo sirve por D-Bus |
| `hwpulse-privd` | Servicio de sistema opcional para los datos que necesitan privilegios |
| `hwpulse` | Cliente de terminal |
| `hwpulse-app` | App de escritorio (GTK4 + libadwaita) |
| Extensión GNOME | Indicador en la barra superior |

## Documentación

- [Plan de implementación](docs/PLAN.md)
- [Arquitectura](docs/ARCHITECTURE.md)
- [Decisiones de arquitectura](docs/adr/)
- [Cómo contribuir](CONTRIBUTING.md)

## Licencia

[GPL-3.0-or-later](LICENSE). Cada archivo de código lleva su cabecera `SPDX-License-Identifier`.
