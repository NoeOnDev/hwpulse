# HwPulse

Monitor de hardware para Linux/GNOME: lo esencial en la barra superior y todo el detalle en una app de escritorio, en tiempo real y sin perjudicar al propio hardware.

> **Estado:** Fase 0 (fundamentos). Todavía no lee hardware.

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
