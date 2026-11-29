# 0006 — Alertas en el daemon y archivos que se conservan entre sesiones

**Estado:** Aceptada · 2026-11-27 · Matiza dos reglas del [ADR 0004](0004-performance-rules.md)

## Contexto

La Fase 7 agrega notificaciones cuando algo va mal: temperaturas altas, salud o desgaste del SSD, batería baja de los periféricos y apagados inesperados nuevos. Para que avisen también con la app cerrada, alguien tiene que leer esas métricas aunque no haya ningún cliente, lo que choca con "leer solo lo que tiene suscriptores". Además:

- Detectar un apagado inesperado *nuevo* exige recordar el recuento anterior entre arranques, lo que choca con "sin escrituras al SSD".
- Los ajustes de las alertas tienen que guardarse en algún sitio.

## Decisión

**Las alertas viven en el daemon** (`hwpulsed/src/alerts.rs`, lógica pura con pruebas). El daemon se suscribe a sí mismo con una suscripción interna (dueño `@alerts`) que usa el mismo planificador: las métricas que vigilan las reglas se leen cada **10 s**, o más a menudo si un cliente ya las pide, y la suscripción interna no emite señales. Tras cada ciclo, el motor evalúa los valores nuevos y envía las notificaciones por `org.freedesktop.Notifications`.

**Reglas incluidas** (umbral por defecto, todas activas):

| Regla | Métricas | Aviso | Espera | Rearme |
|---|---|---|---|---|
| `cpu_temp` | `cpu.package.temp` | ≥ 95 °C | 60 s | < 90 °C |
| `gpu_temp` | `gpu.*.temp` | ≥ 87 °C | 60 s | < 82 °C |
| `ssd_temp` | `disk.*.temp` | ≥ 70 °C | 60 s | < 65 °C |
| `ssd_health` | `disk.*.smart.health` | distinto de "Correcta" (urgente) | — | al volver a "Correcta" |
| `ssd_wear` | `disk.*.smart.percent_used` | ≥ 90 % | — | — |
| `peripheral_battery` | `peripheral.*.battery` | ≤ 15 % | — | > 20 % |
| `unsafe_shutdowns` | `disk.*.smart.unsafe_shutdowns` | el recuento sube | — | — |

- Una alerta avisa **una vez** cuando empieza, tras mantenerse el tiempo de espera, para no avisar por un pico.
- Se rearma solo al volver claramente a lo normal (histéresis) y, como mínimo, **10 minutos** después del último aviso.
- Una repetición sustituye la burbuja anterior en lugar de acumularse.

**La regla de la GPU es pasiva.** Solo evalúa las lecturas que ya se hacen para otro cliente; la barra, por defecto, muestra la temperatura de la GPU. Mantener NVML cargado solo para las alertas costaría unos 19 MB permanentes (ADR 0004). Con la barra desactivada, la GPU no se vigila. Las demás métricas vigiladas son baratas: el registro del CPU y eventos de UPower, UDisks2 y HID++. La temperatura NVMe es la única que cuesta algo: se lee como mucho cada 10 s y solo si hubo actividad de disco desde la lectura anterior. Si el SSD ya había entrado en reposo (APST) tras esa actividad, la lectura lo despierta un momento. Con el disco inactivo no se lee nunca.

**Archivos que se conservan** (TOML pequeños, escritos de forma atómica con un archivo temporal y `rename`):

| Archivo | Contenido | Cuándo se escribe |
|---|---|---|
| `$XDG_CONFIG_HOME/hwpulse/alerts.toml` | Reglas desactivadas y umbrales cambiados | Al cambiar una regla (`SetAlertRule`) |
| `$XDG_STATE_HOME/hwpulse/counters.toml` | Último recuento de apagados inesperados por disco | Solo cuando el recuento cambia: unas pocas veces al año |

Si un archivo falta o no se entiende, se usan los valores por defecto y nunca es un error fatal.

**Contrato D-Bus** (`dev.hwpulse.Daemon1`): `ListAlertRules`, `SetAlertRule`, `GetActiveAlerts` y la señal `AlertsChanged`. La CLI lo usa en `hwpulse alerts` y la app lo usará en sus preferencias (Fase 7c).

## Cambios sobre el ADR 0004

- **Escrituras al SSD:** el historial sigue solo en RAM. Se permiten los dos archivos anteriores porque se escriben solo cuando cambian, como mucho unos bytes cada vez.
- **Presupuesto de memoria:** pasa de < 10 MB a **< 12 MB** sin NVML. Los vigilantes por eventos de las fases 5 y 6 (PipeWire, BlueZ, udev y HID++) agregan unos 6 MB de librerías e hilos. Arrancarlos perezosamente ahorraría 1–2 MB a cambio de que esas páginas tarden más la primera vez, y no compensa.

## Consecuencias

- Sin ningún cliente, el daemon ya no está totalmente parado: lee unas pocas métricas cada 10 s. Medido: **0,000 % de CPU, 0,9 despertares/s y 11,3 MiB** (antes 0,3 despertares/s).
- Las alertas funcionan sin la app y sin la barra, salvo la de la GPU.
- Los umbrales se validan en el daemon: cada regla tiene un rango aceptado, y un valor fuera de rango en el archivo se ignora.
- Con fixtures (`--sysroot`) no hay alertas ni archivos.

## Alternativas descartadas

- **Alertas en la extensión:** solo funcionarían con GNOME Shell y la barra activa, y duplicarían la lógica en JavaScript.
- **Proceso aparte para las alertas:** otro proceso residente con su propia memoria, para leer los mismos datos.
- **Guardar los ajustes en GSettings:** obligaría al daemon a enlazar GLib/GIO (varios MB) y lo ataría a GNOME.
- **Alertas sin memoria de los apagados:** solo se podría avisar del total, no de los nuevos.
