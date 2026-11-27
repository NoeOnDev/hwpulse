# 0004 — Reglas de rendimiento para no perjudicar al hardware

**Estado:** Aceptada · 2026-11-27

## Contexto

Un monitor mal hecho se convierte en lo que más consume, y puede impedir que el hardware descanse. Mediciones en el equipo de referencia (HP Victus 16-d0xxx), coste por lectura:

| Fuente | Coste | Observación |
|---|---|---|
| `coretemp` | 23 µs | Registro del CPU |
| `acpitz` | 456 µs | ACPI + controlador de la placa |
| `hp-wmi` (ventiladores) | 753 µs | Llamada WMI a la BIOS |
| Temperatura NVMe (hwmon) | 793 µs | **Envía un comando al SSD y lo saca del reposo APST** |

## Decisión

Las 11 reglas de la sección "Reglas de rendimiento" de [PLAN.md](../PLAN.md) son **obligatorias**. Las más importantes:

- Nunca lanzar procesos; leer archivos, librerías y D-Bus.
- Leer solo lo que tiene suscriptores, agrupado en un despertar por nivel.
- No despertar dispositivos en reposo: NVIDIA (`runtime_status`), NVMe (solo si `/proc/diskstats` cambió), Bluetooth y Logitech (solo eventos).
- Historial en RAM; sin escrituras al SSD.
- Presupuesto del daemon: **< 0,5 % de un núcleo y < 10 MB de RAM** con la barra activa.

## Consecuencias

- Cada proveedor declara su nivel y su presupuesto, y el daemon mide su coste real.
- Cada fase se cierra con una medición de consumo; si se supera el presupuesto, la fase no está terminada.
