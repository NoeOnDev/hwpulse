# 0004 — Reglas de rendimiento para no perjudicar al hardware

**Estado:** Aceptada · 2026-11-27 · El presupuesto de memoria (ahora < 12 MB) y la regla de escrituras al SSD los matiza el [ADR 0006](0006-alerts.md)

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

- Cada proveedor declara su nivel y su presupuesto, y el daemon mide su coste real (`hwpulse stats`).
- Cada fase se cierra con una medición de consumo (`scripts/measure.sh`); si se supera el presupuesto, la fase no está terminada.

## Mediciones de la Fase 1 (2026-11-27)

Daemon en release, equipo de referencia, 60 s por escenario:

| Escenario | CPU (de 1 núcleo) | Despertares/s | RSS |
|---|---|---|---|
| Sin clientes | 0,000 % | 0,3 | 5,1 MiB |
| Barra sin métricas NVIDIA | 0,100 % | 5,1 | 5,2 MiB |
| Barra con métricas NVIDIA | 0,083 % | 4,8 | 24,0 MiB |
| Las 84 métricas cada segundo | 0,117 % | 10,5 | 24,1 MiB |

**NVML queda fuera del presupuesto de memoria.** `nvmlInit` del driver 580 arranca un hilo propio y mapea unos 19 MB, sin depender de qué se consulte después. Por eso el proveedor NVIDIA carga NVML solo mientras alguna métrica NVIDIA tiene suscriptores y la descarga en cuanto deja de tenerlos (`Provider::release`): se recuperan unos 15 MB y volver a cargarla cuesta unos 5 ms. El presupuesto de < 10 MB se aplica al daemon sin NVML.

### App de escritorio (Fase 3)

Con la página Resumen abierta (14 gráficas a 0,5 s), 30 s:

| Proceso | CPU (de 1 núcleo) | Memoria |
|---|---|---|
| Daemon con la app abierta | 0,17 % (13 despertares/s) | 23,9 MiB (con NVML) |
| Daemon tras cerrar la app | 0,00 % (6 despertares/s, solo la barra) | igual |
| App | ~1 % | 60 MiB propios (PSS 81 MiB, RSS 170 MiB) |

El RSS de la app cuenta librerías compartidas con el resto del escritorio (GTK, libadwaita, el driver de NVIDIA). Con `GSK_RENDERER=cairo` la memoria propia baja a 39 MiB con la misma CPU, y con el renderizador `gl` antiguo sube a 116 MiB. Se mantiene el renderizador por defecto de GTK.

### Fuentes de la Fase 5

BlueZ, UDisks2, fwupd y PipeWire funcionan por eventos (no se consultan periódicamente) y udev se escucha desde un hilo bloqueado sin consumo. Con la barra suscrita: **0,02–0,04 % de CPU** y 4,6–7,5 despertares/s, igual que antes. Memoria: 29,9 MiB con NVML cargado; sin NVML, unos **11 MB** (PipeWire agrega ~1,1 MB de librerías y hay dos hilos más), 1 MB por encima del presupuesto de 10 MB. Queda como decisión: subir el presupuesto o arrancar los vigilantes de audio y Bluetooth solo cuando se pidan sus métricas.

### Periféricos Logitech (Fase 6)

HID++ obliga a enviar peticiones al dispositivo inalámbrico, lo que gasta su batería. Por eso cada dispositivo se lee **una vez al conectarse**, con 1,5 s de espera máxima por respuesta, y nunca de forma periódica. El hilo que espera los eventos `hidraw` de udev no consume CPU. Con todo activo: 0,07 % de CPU y 4,5 despertares/s con la barra suscrita.

Coste por lectura observado (`hwpulse stats`): CPU 130 µs, memoria 16 µs, disco 27 µs, iGPU 11 µs, NVIDIA 329 µs, sensores `hwmon` 1,9 ms (ACPI y WMI) y temperaturas NVMe 8 ms (el SSD sale de reposo), estas dos últimas en niveles lentos y la NVMe solo con actividad de disco.

### Alertas (Fase 7a)

El daemon vigila unas pocas métricas para las alertas aunque no haya clientes ([ADR 0006](0006-alerts.md)). Daemon recién arrancado, 60 s:

| Escenario | CPU (de 1 núcleo) | Despertares/s | RSS |
|---|---|---|---|
| Sin clientes (solo alertas) | 0,000 % | 0,9 | 11,3 MiB |
| Barra suscrita | 0,033 % | 6,3 | 29,5 MiB (con NVML) |

La evaluación de las reglas se hace en el mismo despertar que las lecturas y no agrega ciclos. Sin NVML, el daemon cumple el nuevo presupuesto de < 12 MB.

### Modo batería (Fase 7b)

Con la barra activa, 60 s ([ADR 0007](0007-battery-saver-and-export.md)):

| Alimentación | CPU (de 1 núcleo) | Despertares/s | RSS |
|---|---|---|---|
| Conectado a la corriente | 0,033 % | 6,3 | 29,5 MiB (con NVML) |
| Con batería (intervalos ×2) | 0,033 % | 3,8 | 29,6 MiB (con NVML) |

Al volver a conectar el cargador, el planificador recupera los intervalos normales en la siguiente lectura de cada fuente.
