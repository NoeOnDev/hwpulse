# 0003 — Modelo de privilegios: UDisks2 y un servicio de sistema mínimo

**Estado:** Aceptada · 2026-11-27

## Contexto

Algunos datos exigen root: el SMART del NVMe, los vatios RAPL, los contadores PMU de la iGPU, la tabla DMI y la E/S de procesos de otros usuarios. El usuario no quiere escribir la contraseña cada vez.

## Decisión

1. **Primero, servicios del sistema que ya tienen el privilegio.** El SMART completo del NVMe se obtiene de **UDisks2** (`org.freedesktop.UDisks2.NVMe.Controller`) sin root. Lanzar la autoprueba, en cambio, **sí pide la contraseña de administrador**: la política de polkit de UDisks2 la marca como `auth_admin_keep`, igual que en la app Discos de GNOME. Lo mismo con UPower, BlueZ y fwupd.
2. **Para el resto, un servicio propio y mínimo (`hwpulse-privd`):**
   - Usuario de sistema dedicado `hwpulse`, nunca root.
   - Solo las capacidades necesarias: `CAP_DAC_READ_SEARCH` (RAPL, DMI) y `CAP_PERFMON` (PMU i915). `CAP_SYS_PTRACE` solo si se activa la opción de procesos de root.
   - Aislamiento de systemd (`NoNewPrivileges`, `ProtectSystem=strict`, `RestrictAddressFamilies=AF_UNIX`, `SystemCallFilter=@system-service`…).
   - **API de solo lectura** en el bus de sistema; sin acciones ni ejecución de comandos.
   - Vatios entregados **promediados en ventanas de al menos 1 s**, lo que neutraliza el canal lateral PLATYPUS (CVE-2020-8694), que necesita lecturas mucho más finas.
   - Activación bajo demanda por D-Bus y cierre tras 60 s sin clientes.
3. **La contraseña solo se pide al instalar el `.deb`.**

## Alternativas descartadas

| Alternativa | Motivo |
|---|---|
| `sudo` en cada lectura | Es justo lo que se quiere evitar |
| `sudoers` con `NOPASSWD` | Obliga a lanzar procesos y es frágil |
| Binario setuid | Un fallo daría root completo |
| `setcap` sobre un binario que lanza el usuario | Cualquier usuario hereda las capacidades |
| Cambiar permisos con `tmpfiles`/udev | Reabre PLATYPUS para todo el sistema |

## Resultado (Fase 4)

- El servicio arranca por activación D-Bus y se cierra tras 60 s sin llamadas; la contraseña solo se pidió al instalar el `.deb`.
- `systemd-analyze security hwpulse-privd.service`: **1,0 OK**. Lo que queda marcado es lo que necesita: `perf_event_open`, `CAP_DAC_READ_SEARCH`/`CAP_PERFMON` y el socket `AF_UNIX` de D-Bus.
- La política D-Bus deja llamar a los métodos de lectura a cualquier usuario local; solo el usuario `hwpulse` puede tener el nombre del servicio.

## Consecuencias

- El servicio es **opcional**: sin él, HwPulse funciona y solo faltan vatios, uso por motor de la iGPU, DMI completo y procesos de root.
- Su código es pequeño, no depende de `hwpulse-providers` y se audita por separado.
