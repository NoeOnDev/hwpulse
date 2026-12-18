# HwPulse — Plan de implementación

Monitor de hardware completo para Linux/GNOME: un widget en la barra superior con lo esencial y una app de escritorio con todo el detalle, en tiempo real y sin perjudicar al propio hardware.

## Decisiones tomadas

| Tema | Decisión |
|---|---|
| Alcance | Optimizado para el equipo actual (HP Victus 16-d0xxx: Intel i5-11400H + UHD, NVIDIA RTX 3050 Ti, NVMe Kingston), con una capa de **proveedores** para agregar AMD u otros equipos sin rehacer nada |
| Lenguaje | **Rust** para el daemon, el servicio de sistema y la app. **GJS** (JavaScript) para la extensión, porque GNOME Shell no acepta otro |
| App | **GTK4 + libadwaita** con gtk-rs |
| Comunicación | **D-Bus**: bus de sesión para el daemon de usuario y bus de sistema para el servicio con privilegios |
| Instalación | **Paquetes .deb**, uno por componente ([ADR 0028](adr/0028-packages.md)). La contraseña se pide una sola vez, al instalarlos |
| Forma de trabajo | Claude escribe el código y explica las decisiones clave; el usuario prueba y aprueba cada fase |

## Entorno objetivo

- Zorin OS 18.1 (Ubuntu 24.04 "noble"), kernel 7.0, **sesión X11**.
- GNOME Shell **46**, con el panel de Zorin (`zorin-dash`, `zorin-menu`, `zorin-appindicator`). La extensión admite también las versiones 47 a 50 ([ADR 0030](adr/0030-shell-versions.md)).
- GTK 4.14 y libadwaita 1.5 de los repositorios de Ubuntu 24.04. El código debe limitarse a la API de esas versiones.
- PRIME en modo `nvidia`: la NVIDIA dibuja todo el escritorio y nunca entra en reposo.

## Arquitectura

```
                 ┌──────────────────────────────────────────┐
                 │  hwpulse-privd  (servicio de sistema)    │
                 │  usuario "hwpulse" + capacidades mínimas │
                 │  RAPL · PMU i915 · DMI                   │
                 └───────────────────┬──────────────────────┘
                                     │ D-Bus de sistema (solo lectura)
                                     ▼
┌────────────────────────────────────────────────────────────────────┐
│  hwpulsed  (daemon de usuario, systemd --user)                     │
│  Planificador por niveles · suscripciones · historial en RAM       │
│  Proveedores: cpu · mem · nvidia · igpu · nvme · hwmon · power ·   │
│               bluetooth · net · audio · usb · fw · logitech        │
└───────────────┬───────────────────────────────────┬────────────────┘
                │ D-Bus de sesión                   │
                ▼                                   ▼
   ┌──────────────────────────┐        ┌──────────────────────────────┐
   │ Extensión GNOME (GJS)    │ clic → │ hwpulse-app (GTK4+libadwaita)│
   │ Barra + menú resumen     │        │ Detalle, gráficas, historial │
   └──────────────────────────┘        └──────────────────────────────┘
                ▲
   hwpulse-cli (terminal, para depurar y como alternativa a `sensors`)
```

### Estructura del repositorio

```
hwpulse/
├── Cargo.toml                 # workspace
├── crates/
│   ├── hwpulse-core/          # modelo de métricas, unidades, ring buffers, trait Provider
│   ├── hwpulse-i18n/          # textos de la interfaz y sus traducciones (po/)
│   ├── hwpulse-proto/         # contrato D-Bus: nombres, interfaces y proxies de cliente
│   ├── hwpulse-providers/     # un módulo por fuente de datos
│   ├── hwpulsed/              # daemon de usuario: planificador, suscripciones, API D-Bus
│   ├── hwpulse-privd/         # servicio de sistema con privilegios mínimos
│   ├── hwpulse-cli/           # cliente de terminal (binario `hwpulse`)
│   └── hwpulse-app/           # app GTK4 + libadwaita
├── extension/hwpulse@noeondev.github.io/   # extensión GNOME Shell 46 a 50 (ESM); sus traducciones, en extension/po/
├── packaging/
│   ├── debian/                # un directorio por paquete: control, postinst, postrm
│   ├── systemd/               # hwpulsed.service (usuario), hwpulse-privd.service (sistema)
│   ├── dbus/                  # políticas y archivos de activación
│   └── udev/                  # acceso a los periféricos Logitech (HID++)
├── fixtures/                  # copias reales de /sys y /proc para pruebas
├── scripts/                   # captura de fixtures, instalación de desarrollo, benchmarks
└── docs/
```

## Reglas de rendimiento (obligatorias en todo el código)

Estas reglas salen de mediciones reales en este equipo (coste por lectura: `coretemp` 23 µs, ACPI 456 µs, `hp-wmi` 753 µs, temperatura NVMe 793 µs).

1. **Nunca lanzar procesos** (`nvidia-smi`, `smartctl`, `sensors`…). Solo archivos, librerías y D-Bus.
2. **Abrir cada archivo de `/sys` y `/proc` una sola vez** y releerlo desde el principio en cada ciclo.
3. **Usar eventos antes que consultar**: UPower, BlueZ, NetworkManager, PipeWire, fwupd, UDisks2 y udev.
4. **Una sola alarma por nivel**, con `timerfd` y *timer slack* para que el kernel la agrupe con otras. Todos los plazos caen en una misma cuadrícula, para que suscripciones distintas compartan despertar.
5. **Leer solo lo suscrito**: si nadie mira una métrica, no se lee.
6. **No despertar dispositivos** ([ADR 0019](adr/0019-hardware-left-alone.md)):
   - GPU y demás dispositivos con *runtime PM*: nada mientras duermen (`suspended`, `suspending`, `resuming`); despiertos e inactivos, como mucho una lectura por periodo de autosuspensión, para que puedan dormirse.
   - NVMe: leer solo los sensores pedidos, solo si `/proc/diskstats` cambió desde la última lectura, y como mucho cada 10 s.
   - Nunca leer `drivetemp`, los sensores de las tarjetas Wi-Fi ni el hwmon de una GPU Intel dedicada.
   - Bluetooth y Logitech: nunca preguntar al dispositivo en bucle. HID++ solo al conectarse o si se pide desde la app, con un identificador de software propio.
   - No arrancar servicios del sistema: toda llamada a un servicio D-Bus lleva `NO_AUTO_START`.
7. **Sin escrituras al SSD**: historial en RAM con tamaño fijo. Solo se guardan los ajustes de las alertas y el recuento de apagados, y únicamente cuando cambian ([ADR 0006](adr/0006-alerts.md)).
8. **Sin reservas de memoria por ciclo** en el camino caliente; búferes reutilizados ([ADR 0022](adr/0022-fine-performance.md)).
9. **Un mensaje D-Bus por ciclo y cliente**, con todos los valores juntos.
10. **Prioridad baja** en systemd: `Nice=10`, `IOSchedulingClass=idle`, `MemoryMax`.
11. **Auto-medición**: cada proveedor registra cuánto tarda en leer. Si supera su presupuesto cinco lecturas seguidas, el planificador lo lee a la mitad de ritmo hasta que vuelve a ser rápido, y lo anota en el registro.

**Presupuesto del daemon:** menos del 0,5 % de un núcleo de media con la barra activa, y menos de 12 MB de RAM sin NVML (eran 10 MB hasta el [ADR 0006](adr/0006-alerts.md)).

### Niveles de frecuencia

| Nivel | Intervalo | Activo cuando |
|---|---|---|
| `fast` | 250–500 ms | La app está visible, y solo para el panel abierto |
| `bar` | 1 s | La barra está visible |
| `medium` | 2–5 s | Fuentes lentas (`hp-wmi`, ACPI, procesos de la GPU) |
| `slow` | 10 s – 10 min | Temperatura NVMe (condicionada), salud de la batería |
| `event` | — | Señales D-Bus y udev |
| `once` | — | Inventario al arrancar y al conectar dispositivos |

Modificadores: **con batería** todo sube un nivel; **con la pantalla bloqueada** se retienen todas las suscripciones de los clientes y solo se leen las alertas ([ADR 0020](adr/0020-no-reads-nobody-needs.md)).

## Fuentes de datos

| Proveedor | Fuente | Nivel | Privilegio |
|---|---|---|---|
| `cpu` | `/proc/stat`, `cpufreq`, `coretemp`, `intel_pstate`, `platform_profile` | bar | No |
| `cpu.power` | RAPL `energy_uj` (diferencia; vatios promediados ≥ 1 s) | bar | **privd** |
| `mem` | `/proc/meminfo`, `/proc/<pid>/status` | bar | No |
| `mem.modules` | SPD `ee1004` (un módulo visible) y DMI (ambos) | once | DMI: **privd** |
| `nvidia` | NVML con `nvml-wrapper` (handle abierto una vez) | bar; sus procesos, bajo demanda | No |
| `igpu` | `gt_act_freq_mhz`, `rc6_residency_ms` (uso ≈ 1 − ΔRC6/Δt) | bar | No |
| `igpu.engines` | PMU i915 (perf events): render, copia, video, video-enhance de todo el sistema | bar | **privd** (`CAP_PERFMON`) |
| `nvme` | hwmon (temperaturas), condicionado a actividad | slow | No |
| `nvme.smart` | **UDisks2** `NVMe.Controller` (`SmartGetAttributes`, `SmartSelftestStart`) | event | No (polkit para la autoprueba) |
| `disk` | `/proc/diskstats` | bar | No |
| `hwmon` | `hp-wmi` (ventiladores), `acpitz` | medium | No |
| `power` | UPower (batería, cargador, historial) | event | No |
| `bluetooth` | BlueZ (adaptador, dispositivos, batería, perfil y códec) | event | No |
| `logitech` | HID++ por `hidraw` (regla udev de solaar) | event / bajo demanda | No |
| `net` | `/proc/net/dev`, NetworkManager | bar + event | No |
| `audio` | PipeWire (o el protocolo de Pulse como alternativa) | event | No |
| `display` | DRM `/sys/class/drm`, brillo; Mutter para la resolución en uso | event | No |
| `usb` / `pci` | udev | event | No |
| `fw` | fwupd | once | No |
| `system` | DMI público (`/sys/class/dmi/id`), Secure Boot, PRIME, kernel | once | No |

## API D-Bus del daemon (`io.github.NoeOnDev.HwPulse.Daemon`, bus de sesión)

Modelo de **suscripción**: los clientes piden lo que muestran y el daemon solo lee eso.

| Elemento | Firma | Uso |
|---|---|---|
| `ListMetrics()` | `→ a(sssss)` | id, nombre, unidad, categoría, nivel |
| `Subscribe(metrics, interval_ms)` | `as, u → u` | Devuelve un id de suscripción |
| `Unsubscribe(id)` | `u →` | — |
| Señal `Sample(id, ts, values)` | `u, t, a{sv}` | Unicast al suscriptor, una por ciclo |
| `GetSnapshot(metrics)` | `as → a{sv}` | Último valor sin suscribirse |
| `GetHistory(metric, seconds)` | `s, u → a(td)` | Para las gráficas |
| `GetInventory()` | `→ s` (JSON) | Datos estáticos: modelos, firmware, ranuras… |
| `GetSelfStats()` | `→ a{sv}` | CPU, RAM y coste por proveedor del propio daemon |

- Ids de métrica jerárquicos y estables: `cpu.package.temp`, `cpu.core.3.temp`, `gpu.nvidia.0.util`, `disk.nvme0.smart.percent_used`.
- Si un cliente desaparece del bus, sus suscripciones se cancelan solas.

## Servicio con privilegios (`hwpulse-privd`)

- **Usuario de sistema propio `hwpulse`**, creado por el `postinst` del .deb. No corre como root.
- **Capacidades:** `CAP_DAC_READ_SEARCH` (RAPL, DMI) y `CAP_PERFMON` (PMU i915), solo para abrir esas fuentes al arrancar; después las suelta todas ([ADR 0024](adr/0024-gpu-processes-only.md)).
- **Aislamiento con systemd:** `NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `RestrictAddressFamilies=AF_UNIX`, `SystemCallFilter=@system-service`, `MemoryMax=32M`.
- **Activación por D-Bus:** arranca cuando el daemon lo pide y **se cierra tras 60 s sin clientes**.
- **API de solo lectura**, sin acciones ni comandos. Los vatios se entregan **promediados en ventanas de al menos 1 s**, lo que neutraliza el canal lateral PLATYPUS. Límite de frecuencia de consultas por cliente.
- **DMI:** se lee una vez y se guarda en memoria.
- **Opcional:** si no está instalado o falla, el daemon sigue funcionando sin esas métricas y la app indica qué falta.

## Extensión GNOME Shell 46 a 50

- Formato ESM (GNOME 45+), con `PanelMenu.Button`, etiquetas `St` y `PopupMenu`.
- **No calcula nada**: muestra lo que envía el daemon y solo actualiza las etiquetas que cambiaron.
- **Barra configurable** desde sus preferencias (`prefs.js` con libadwaita): elegir qué métricas aparecen, orden, iconos y umbrales de color.
- **Al hacer clic**: menú resumen con una fila por componente y sus valores clave (CPU, RAM, cada GPU, cada disco, batería, ventiladores, periféricos), con scroll si no cabe en la pantalla; cada fila abre la app en su página (desde su `.desktop`, con la página en `HWPULSE_PAGE`). Debajo, "Abrir HwPulse" y "Preferencias". Las filas, su orden y sus valores se eligen en las preferencias (página «Menú», [ADR 0025](adr/0025-menu-rows.md)).
- **Al desactivarse o bloquearse la pantalla**, cancela su suscripción.
- **Riesgo a validar pronto:** cómo y dónde se integra con el panel de Zorin.

## App GTK4 + libadwaita

- `AdwApplication` de instancia única, con `AdwNavigationSplitView`.
- **Barra lateral:** Resumen · CPU · NVIDIA · iGPU · Memoria · Almacenamiento · Batería · Bluetooth y periféricos · Red · Audio · Pantallas · Firmware y sistema · HwPulse (consumo propio).
- **Gráficas propias** con un widget que dibuja vía `GtkSnapshot`, sin librerías pesadas. El historial se pide con `GetHistory`.
- **Suscripción ligada a lo visible**: solo el panel abierto usa el nivel `fast`; al minimizar, la app vuelve al nivel `bar` o se da de baja.
- **Acciones** (fase posterior): lanzar autoprueba SMART (UDisks + polkit) y ajustes de Logitech.

## Fases

Cada fase termina con una demostración en este equipo y una medición del consumo, antes de pasar a la siguiente.

### Fase 0 — Fundamentos
- Instalar Rust con `rustup` y las dependencias de compilación de GTK4, libadwaita, udev y PipeWire.
- `git init`, workspace de Cargo, `rustfmt`, `clippy` y `cargo test` como verificación estándar.
- Script que **captura fixtures** de `/sys` y `/proc` de este equipo para las pruebas.
- Fijar las versiones de las crates. Verificadas en crates.io el 2026-11-27; cada una se agrega al `Cargo.toml` del workspace en la fase en que se empiece a usar:

  | Crate | Versión | Uso |
  |---|---|---|
  | `tokio` | 1.54 | Runtime `current_thread` de los daemons |
  | `zbus` | 6.5 (feature `tokio`) | D-Bus |
  | `nvml-wrapper` | 0.13 | GPU NVIDIA |
  | `udev` | 0.9 | Eventos de dispositivos |
  | `rustix` | 1.1 | Llamadas al sistema seguras (`timerfd`, `pread`, `perf_event_open`) |
  | `serde` / `serde_json` | 1.0 | Inventario y configuración |
  | `thiserror` / `anyhow` | 2.0 / 1.0 | Errores en bibliotecas / binarios |
  | `tracing` / `tracing-subscriber` | 0.1 / 0.3 | Logs |
  | `clap` | 4.6 | CLI |
  | `gtk4` / `libadwaita` | 0.11 (`gnome_46`) / 0.9 (`v1_5`) | App |

**Hecho cuando:** `cargo build` y `cargo test` pasan en el workspace vacío y los fixtures están capturados.

### Fase 1 — Daemon de usuario (MVP)
- `hwpulse-core`: modelo de métricas, unidades, ring buffers y trait `Provider` (con un directorio raíz configurable para leer los fixtures en las pruebas).
- Planificador por niveles con suscripciones y auto-medición.
- Proveedores: `cpu`, `mem`, `nvidia`, `igpu` (sin PMU), `nvme` (temperatura condicionada), `hwmon`, `power`.
- API D-Bus y `hwpulse-cli` (`list`, `get`, `watch`).
- Unidad `systemd --user` para el daemon.

**Hecho cuando:** `hwpulse-cli watch` muestra los datos en vivo, las pruebas con fixtures pasan y el daemon cumple el presupuesto (< 0,5 % CPU, < 10 MB).

**Estado (2026-11-27):** completada. 84 métricas en el equipo de referencia, 0,1 % de CPU con la barra activa y 5,2 MiB sin NVML (mediciones en el ADR 0004). Quedan para fases posteriores: la pausa con la pantalla bloqueada (la extensión cancelará su suscripción, Fase 2) y subir de nivel con batería (Fase 7).

### Fase 2 — Extensión de la barra
- Indicador con las métricas elegidas, menú resumen y preferencias.
- Pausa al bloquear la pantalla y limpieza al desactivarse.
- Validar la integración con el panel de Zorin.

**Hecho cuando:** el indicador funciona en la barra real sin afectar a la fluidez de GNOME Shell durante una sesión de uso normal.

**Estado (2026-11-27):** extensión activa en el equipo de referencia sin errores. Integración con Zorin validada: el diseño usa la barra superior estándar de GNOME (con `zorin-dash` abajo y `zorin-taskbar` desactivado), así que el indicador se agrega con `Main.panel.addToStatusArea`, como las extensiones de Zorin. En tres rondas de 20 s con y sin la extensión, el consumo de GNOME Shell (0,2–4,4 % de un núcleo según la actividad del escritorio) no mostró una diferencia distinguible del ruido.

### Fase 3 — App de escritorio (base)
- Ventana, navegación, página de resumen y páginas de CPU, NVIDIA, iGPU, Memoria y Almacenamiento con gráficas.
- Suscripción ligada al panel visible y botón de la extensión que abre la app.

**Hecho cuando:** la app muestra datos en vivo e historial, y el consumo del daemon vuelve al nivel de la barra al cerrarla.

**Estado (2026-11-27):** completada. La app genera sus páginas a partir de las categorías del daemon (Resumen, Procesador, Memoria, Gráficos, Almacenamiento, Sensores, Energía, Periféricos y HwPulse) con tarjetas con gráfica de los últimos 2 minutos, mosaicos por hilo o núcleo y una lista de detalles. Solo la página visible está suscrita, a 0,5 s; al minimizar se cancela la suscripción y al cerrar la app el daemon vuelve al nivel de la barra (mediciones en el ADR 0004). El menú de la barra muestra "Abrir HwPulse" cuando la app está instalada.

### Fase 4 — Servicio con privilegios y primer .deb
- `hwpulse-privd`: RAPL, PMU i915 y DMI, con su unidad systemd, política D-Bus y aislamiento.
- Integración opcional en el daemon.
- Primer paquete con `cargo-deb`: usuario de sistema, unidades, políticas, extensión, app y `.desktop`.

**Hecho cuando:** tras instalar el .deb, los vatios del CPU, el uso por motor de la iGPU y los dos módulos de RAM aparecen **sin pedir contraseña**, y `systemd-analyze security hwpulse-privd` da una puntuación baja (buena).

**Estado (2026-11-27):** completada. Tras `apt install` del paquete, el daemon activa `hwpulse-privd` por D-Bus sin contraseña y ofrece el consumo RAPL (paquete 19,4 W, igual que `turbostat`), los cuatro motores de la iGPU (video 3,7 %, igual que `intel_gpu_top`) y los dos módulos de RAM con los mismos datos que `dmidecode`. `systemd-analyze security` da **1,0 OK** (UPower 2,4, fwupd 4,5, udisks2 9,6 en el mismo equipo). La zona `psys` marca ~0 W con el cargador conectado en el equipo de referencia (`turbostat` coincide); queda por comprobar con batería. Pendiente para más adelante: E/S y uso de GPU de procesos de root (`CAP_SYS_PTRACE`, opcional; hecho en la 8c).

### Fase 5 — Resto de fuentes
- SMART por UDisks2 (con autoprueba vía polkit), BlueZ, red, audio, pantallas, USB y PCI con udev, fwupd, inventario completo.
- Páginas de la app para cada categoría.

**Hecho cuando:** la app cubre todo lo revisado en la sesión de diagnóstico inicial, sin lanzar ningún proceso externo.

**Estado (2026-11-27):** completada, salvo el botón de autoprueba SMART. Fuentes nuevas, todas sin root y sin procesos externos: SMART del NVMe (UDisks2, mismos datos que `smartctl`), Bluetooth con perfil y códec (BlueZ), red (`/proc/net/dev`, sysfs y `/proc/net/wireless`), audio con volúmenes, salidas y entradas predeterminadas y apps reproduciendo o usando el micrófono (PipeWire, mismos datos que `wpctl`), pantallas (DRM y EDID), dispositivos USB y PCI con nombres de `usb.ids`/`pci.ids` y actualización al conectar (udev), sistema (DMI, SO, kernel, Secure Boot, PRIME, tiempo encendido) y versiones de firmware (fwupd). La app agrega las páginas Red, Audio, Pantallas, Dispositivos y Sistema.

Pendiente: la autoprueba SMART necesita la contraseña de administrador (polkit de UDisks2 la define como `auth_admin_keep`), así que se deja como acción opcional de la app con el diálogo de contraseña de GNOME.

### Fase 6 — Logitech HID++
- Lectura al conectar y bajo demanda: batería, firmware, DPI, SmartShift, rueda, háptica, botón de presión, retroiluminación, Easy-Switch y equipos emparejados.
- Protocolo basado en lo que implementa solaar, como referencia.
- Más adelante: escritura de ajustes (por ejemplo, reasignar el botón háptico).

**Hecho cuando:** los datos coinciden con `solaar show` y consultar un dispositivo dormido no lo despierta en bucle.

**Estado (2026-11-27):** completada (solo lectura). Cliente HID++ 2.0 propio (`hidpp.rs`) para dispositivos Logitech conectados directamente por Bluetooth: firmware, DPI, SmartShift y fuerza de la rueda, desplazamiento, háptica, retroiluminación, teclas Fn, canal Easy-Switch y equipos emparejados; mismos datos que `solaar show` en el MX Master 4 y el MX Keys Mini. Cada dispositivo se lee una sola vez al conectarse (evento `hidraw` de udev); si no responde (dormido) se reintenta a los 1, 5 y 15 minutos y luego se espera a la próxima conexión. HwPulse nunca escribe en el dispositivo (solaar, en cambio, reescribe el nombre del equipo emparejado si no coincide). El paquete instala una regla udev que da acceso a esos nodos al usuario de la sesión activa, igual que solaar pero limitada a Bluetooth. Pendiente: receptores Unifying/Bolt (USB) y cambiar ajustes desde la app (hechos en la 8a y la 8b).

### Fase 7 — Pulido y extras
Se hace por partes, cada una con su revisión y su commit:

- **7a — Alertas con notificaciones:** temperaturas, salud y desgaste del SSD, batería baja de periféricos y apagados inesperados nuevos.
- **7b — Perfil con batería y exportación:** intervalos más largos al funcionar con batería; exportar el historial.
- **7c — Preferencias de la app:** ajustes de la app y de las alertas, y botón de autoprueba SMART (con el diálogo de contraseña de polkit).
- **7d — Segundo proveedor de referencia** (AMD) para validar que la capa de proveedores es realmente extensible.

**Estado 7a (2026-11-27):** completada. Las alertas viven en el daemon ([ADR 0006](adr/0006-alerts.md)): siete reglas activas por defecto, con espera, histéresis y 10 minutos de silencio entre avisos, y notificaciones del escritorio. Se configuran con `hwpulse alerts` (la app lo hará en la 7c) y se guardan en `~/.config/hwpulse/alerts.toml`. Probadas en el equipo de referencia: la de temperatura del CPU (con el umbral bajado a 40 °C) avisó a los 60 s, y la de batería de los periféricos (umbral al 50 %) avisó del mouse y del teclado al momento. Sin clientes, el daemon mide 0,000 % de CPU, 0,9 despertares/s y 11,3 MiB.

**Estado 7b (2026-11-27):** completada ([ADR 0007](adr/0007-battery-saver-and-export.md)).
- **Modo batería:** con el cargador desconectado, el daemon multiplica por 2 todos los intervalos (la barra pasa a 2 s y la app a 1 s). Sigue el aviso de UPower, sin consultas. Se desactiva con `hwpulse power --saver off`.
- **Prueba real:** con la laptop desconectada de la corriente, los despertares bajaron de 6,3 a 3,8 por segundo y al volver a conectarla se volvió a 1 s.
- **Exportación:** `hwpulse export` (CSV o JSON) y el botón "Exportar historial" de cada página de la app, con el formato compartido en `hwpulse-core::export`.

**Estado 7c (2026-11-27):** completada ([ADR 0008](adr/0008-preferences-and-self-test.md)).
- **Preferencias de la app** (menú ☰ o Ctrl+,): frecuencia de actualización (0,5, 1 o 2 s, guardada en GSettings), modo batería y cada regla de alerta con su umbral, estas dos últimas guardadas por el daemon.
- **Autoprueba SMART:** botón "Iniciar" en la fila "Última autoprueba" de Almacenamiento, y `hwpulse selftest nvme0n1` desde la terminal. polkit pide la contraseña de administrador y HwPulse nunca la ve.
- **Probado en el equipo de referencia:** el diálogo de polkit apareció, la prueba empezó y su progreso se vio en la app; los cambios de frecuencia y de umbrales se aplicaron y guardaron.
- **Fallo corregido:** un segundo `hwpulsed` ya no puede quitarle el nombre del bus al primero, lo que habría duplicado las alertas.

**Estado 7d (2026-11-27):** completada ([ADR 0009](adr/0009-second-vendor-amd.md)).
- **CPU AMD:** `k10temp` da `cpu.package.temp` (antes `cpu.tctl.temp`, que habría dejado sin dato la barra, el resumen y la alerta) y `cpu.ccd.<n>.temp`.
- **GPU AMD:** nuevo proveedor `amdgpu`, solo con sysfs, con uso, VRAM, tres temperaturas (incluida la de la VRAM), consumo, frecuencias y ventilador, sin despertar una GPU en reposo.
- **Fixture sintética:** `fixtures/synthetic-amd-desktop` está escrita a partir de la documentación del kernel. Con ella se comprobaron las pruebas, el daemon con `--sysroot` y la app.
- **Sin cambios en el equipo de referencia.** Falta probarlo en hardware AMD real.

**Fase 7 completada.**

### Fase 8 — Antes de publicar
Por partes, cada una con su revisión y su commit:

- **8a — Receptores USB de Logitech:** leer los periféricos conectados a receptores Unifying, Bolt o Lightspeed.
- **8b — Cambiar ajustes desde la app:** sensibilidad (DPI), tasa de sondeo, rueda (SmartShift, alta resolución, sentido) y teclas Fn.
- **8c — Procesos:** vista de procesos con CPU, memoria, E/S de disco y GPU. Los procesos de root se ven con un interruptor en la app que activa un permiso extra del servicio con privilegios, con la contraseña de administrador.
- **8d — Perfil "Ahorro de energía" de GNOME:** el modo batería también se aplica cuando ese perfil está activo.

**Estado 8a (2026-11-27):** completada ([ADR 0010](adr/0010-logitech-receivers.md)).
- Los periféricos tras un receptor se leen por su propio nodo `hidraw`, igual que los de Bluetooth.
- Se agregan el tipo de conexión, la tasa de sondeo y el estado de los perfiles internos.
- **Probado en el equipo de referencia** con un G304 Lightspeed (3200 DPI, 1000 Hz, perfil 1), además del MX Master 4 y el MX Keys Mini por Bluetooth.
- **Fallo corregido (8a):** la unidad de systemd del daemon solo permitía sockets `AF_UNIX`, así que en la versión instalada el monitor de udev no podía abrirse y no se detectaban los dispositivos conectados después de arrancar (USB, pantallas, Logitech). Ahora permite también `AF_NETLINK`.

**Estado 8b (2026-11-27):** completada ([ADR 0011](adr/0011-peripheral-settings.md)).
- **Qué se puede cambiar:** DPI, tasa de sondeo, perfiles internos, modo, umbral y fuerza de SmartShift, sentido del desplazamiento y teclas Fn, cada uno solo si el dispositivo lo tiene y dentro de lo que declara aceptar.
- **Cómo:** desde el diálogo "Configurar…" de la página Periféricos o con `hwpulse peripherals set`. Cada cambio se confirma releyéndolo del dispositivo.
- **Resolución de la rueda:** no se ofrece cambiarla, porque la gestiona el kernel.
- **Probado** en el G304, el MX Master 4 y el MX Keys Mini, dejando cada ajuste como estaba.

**Estado 8c (2026-11-27):** completada ([ADR 0012](adr/0012-processes.md)).
- **Página Procesos** de la app y `hwpulse top`: CPU, memoria, lectura y escritura de disco, uso de GPU y VRAM por proceso, ordenables.
- **GPU:** uso y VRAM de todos los procesos, root incluido, sin permisos (NVML).
- **Disco de los procesos del sistema:** con el interruptor de la página. polkit pide la contraseña de administrador una vez y el servicio con privilegios conserva entonces `CAP_SYS_PTRACE`; si no, lo descarta al arrancar.
- **Coste:** unos 9 ms por escaneo y cerca del 0,5 % de CPU solo con la página abierta.
- **Probado instalado:** contraseña con polkit al activarlo, permiso conservado o descartado según la opción, y E/S de los procesos de root visible.

**Estado 8d (2026-11-27):** completada ([ADR 0013](adr/0013-power-saver-profile.md)). El modo batería se aplica también con el perfil "Ahorro de energía" de GNOME, que se sigue por su señal de cambio. Probado cambiando de perfil: la barra pasa a 2 s y vuelve a 1 s.

**Fase 8 completada.**

**Mejoras tras publicar (2026-11-27):** la barra muestra por defecto el uso de la GPU junto a su temperatura, y "reposo" cuando la GPU dedicada duerme (antes, guiones). El menú pasó de una lista de unas 40 filas, más alta que la pantalla y sin scroll, a una fila por componente; si aun así no cabe, se desplaza. Probado en un GNOME Shell anidado: con la pantalla real, a 560 px y a 380 px de alto (aparece la barra de desplazamiento y "Abrir HwPulse" sigue visible), y con la fixture de AMD con una GPU dormida.

### Fase 9 — Revisión de la interfaz

Revisión de punta a punta de la app y de la extensión en un GNOME Shell anidado (`scripts/nested-shell.sh`), y mejoras en cuatro partes:

- **9a — Errores y coherencia** ([ADR 0014](adr/0014-ui-coherence.md)): colores de aviso de la barra y el menú con los umbrales de las alertas, en píldoras legibles en paneles claros; gráficas escalonadas para datos lentos y por eventos; sin tarjetas vacías; páginas estáticas sin frecuencia ni exportar; procesos con la CPU sobre el total y nombres completos.
- **9b — Extensión:** iconos en la barra (por defecto) en vez de "CPU / RAM / GPU", menú con iconos y minibarras, nombres cortos de periféricos, preferencias con nombres legibles, selector por categorías y vista previa.
- **9c — App: navegación y Resumen:** iconos y grupos en la barra lateral, Resumen con una tarjeta por componente, secciones por dispositivo, gráficas con escala, tiempo y valor al pasar el cursor.
- **9d — App: Procesos:** buscador, orden al dar clic en el encabezado e icono de cada aplicación.

**Estado 9a (2026-11-27):** completada. Probado en el GNOME Shell anidado con el hardware real: con la alerta del CPU bajada a 78 °C, 76 °C sale en ámbar y 78 °C en rojo sobre el panel claro de Zorin; la tarjeta vacía del segundo sensor del SSD ya no aparece; la temperatura del SSD y la batería se dibujan como líneas continuas; Sistema no muestra frecuencia ni exportar; Procesos muestra `frigate.detector:onnx` en vez de `frigate.detecto` y la CPU de `tracker-extract` en 13 % en vez de 154,9 %. El "— —" de la batería en el menú venía del script de prueba (la extensión arrancaba antes que el daemon de desarrollo y D-Bus lanzaba el instalado); el script ahora espera al daemon.

**Estado 9b (2026-11-27):** completada. Iconos simbólicos propios (procesador, memoria, gráfica, ventilador, termómetro) y del tema (disco, batería, red, mouse, teclado), a 16 px, su tamaño de diseño. La clave `show-tags` pasa a ser `tag-style` (`icons` por defecto, `text` o `none`). El menú lleva el icono de cada fila y una barra de uso de ancho fijo cuando su primer valor es un porcentaje, y acorta los nombres de periféricos ("G304 Lightspeed Wireless Gaming Mouse" → "G304"). Las preferencias muestran una vista previa de la barra con los valores actuales (cada 2 s mientras están abiertas), cada métrica por su nombre con el componente y el identificador debajo, y un diálogo para agregar con las métricas agrupadas por componente, buscador y patrones en "Avanzado". Probado en el GNOME Shell anidado con el panel de Zorin y con un GNOME estándar, los tres estilos de etiqueta. La prueba destapó que el script dejaba a dconf guardar los ajustes de la sesión de prueba en `~/.config/dconf/hwpulsenested` (nunca en la base del usuario); ahora todo el bus privado usa la carpeta temporal.

**Estado 9c (2026-11-27):** completada. La barra lateral lleva el icono de cada página y los grupos Hardware, Sistema y Herramientas; la app usa los iconos que instala la extensión (y, en compilaciones de desarrollo, los del repositorio). El Resumen tiene una tarjeta por componente (procesador, memoria, cada GPU, cada disco, batería, ventiladores y periféricos) con el valor principal, los secundarios debajo y la gráfica; dar clic en una tarjeta abre su página. Las páginas con varios dispositivos los separan con un título (iGPU Intel y GPU NVIDIA; Ethernet, Wi-Fi y Tailscale), y Red junta descarga y subida en una gráfica de dos líneas por interfaz y oculta las desconectadas. Las gráficas muestran el valor más alto de su escala, "hace 2 min" y, al pasar el cursor, el valor y cuándo fue. Las frecuencias de 1000 MHz o más se muestran en GHz (`3.49 GHz`) en la app, la terminal y la extensión. Probado en el GNOME Shell anidado con el hardware real.

**Estado 9d (2026-11-27):** completada. La página Procesos tiene un buscador (nombre, usuario o PID), ordena por cualquier columna al dar clic en su encabezado (una flecha marca la columna y el sentido; dar clic otra vez invierte el orden) y muestra el icono de la aplicación de cada proceso, buscado entre las aplicaciones instaladas por su ejecutable o su identificador; los procesos sin aplicación llevan un icono genérico atenuado. El desplegable "Ordenar por" desaparece. Probado en el GNOME Shell anidado: buscar "frig" deja solo los procesos de Frigate y el encabezado "Memoria" los ordena de mayor a menor.

**Fase 9 completada.**

### Fase 10 — Revisión de punta a punta

Revisión del código completo (daemon, proveedores, servicio con privilegios, app, extensión y paquete), en cinco partes:

- **10a — Dejar en paz al hardware** ([ADR 0019](adr/0019-hardware-left-alone.md)): nada despierta una GPU o un dispositivo suspendido, un SSD sin actividad ni un periférico dormido, y las llamadas a los servicios del escritorio no los arrancan.
- **10b — Ninguna lectura que nadie necesite** ([ADR 0020](adr/0020-no-reads-nobody-needs.md)): nada se lee con la pantalla bloqueada, la app se pausa en cuanto su página no se ve y la barra lee solo lo visible.
- **10c — Errores de comportamiento** ([ADR 0021](adr/0021-correct-behaviour.md)): arranque con la sesión, alertas, solo valores actuales y dispositivos que llegan después.
- **10d — Rendimiento fino** ([ADR 0022](adr/0022-fine-performance.md)): sin copias por ciclo, una conexión al bus del sistema y procesos más baratos.
- **10e — Mejoras menores** ([ADR 0023](adr/0023-minor-hardening.md)): límites por cliente, menos registro, menos permisos en el servicio con privilegios y el acceso a los periféricos documentado.

**Fase 10 completada (2026-11-29).** Cada parte, probada con el paquete instalado en el equipo de referencia.

### Fase 11 — Más centrada en el hardware

Por partes, cada una con su revisión y su commit:

- **11a — Quitar la vista de procesos:** la página Procesos, `hwpulse top`, `GetProcesses` y la E/S de los procesos del sistema. El Monitor del sistema de GNOME, que traen Ubuntu y Zorin, ya muestra la CPU, la memoria y el disco de cada proceso. Se conservan, en la página Gráficos, los procesos que usan la GPU NVIDIA (NVML, sin permisos), que el Monitor del sistema no muestra.
- **11b — Menú de la barra personalizable:** en las preferencias de la extensión, mostrar u ocultar cada fila del menú (procesador, memoria, swap, cada GPU, cada disco, batería, ventiladores y periféricos), elegir sus valores entre los que ofrece el equipo y ordenarlas. Hoy las filas son una tabla fija en `format.js`; pasaría a GSettings, con esa tabla como valor por defecto. El menú solo lee mientras está abierto, así que más valores no cuestan nada con el menú cerrado.
- **11c — CLI:** avisar cuando un patrón no coincide con ninguna métrica. Hoy `hwpulse get 'mem.*'` no escribe nada, sin decir que las métricas se llaman `memory.*`.

**Estado 11a (2026-11-29):** completada ([ADR 0024](adr/0024-gpu-processes-only.md)).
- **Página Gráficos:** bajo las gráficas de la GPU NVIDIA, los procesos que la usan, con su uso, su VRAM y el icono de su aplicación. Unos 2,3 ms por consulta, cada 2 s y solo con la página a la vista.
- **Servicio con privilegios:** suelta todas sus capacidades al abrir sus fuentes y no ve otros procesos. Ya no tiene acción de polkit ni archivo de estado. `systemd-analyze security` pasa de 1,2 a **0,9 SAFE**.
- **Probado instalado:** la lista muestra los 8 procesos que usan la GPU, Frigate (root) incluido. El servicio corre con `CapPrm`, `CapEff` y `CapAmb` a 0, y siguen llegando el consumo RAPL, los motores de la iGPU y los módulos de RAM. Al actualizar, `/var/lib/hwpulse` desaparece.

**Estado 11b (2026-11-29):** completada ([ADR 0025](adr/0025-menu-rows.md)).
- **Página «Menú» de las preferencias de la extensión:** cada fila se muestra u oculta con su interruptor, se ordena con flechas y, desplegada, deja elegir sus valores entre los números y estados cortos que ofrece el equipo. «Restablecer» vuelve al menú por defecto.
- **Una fila por GPU y por disco**, cada una con sus propios valores. Las baterías y los periféricos, en cambio, se configuran juntos.
- **Probado en el GNOME Shell anidado** con el hardware real: el menú por defecto no cambia, el menú sigue una configuración guardada y se rehace si está abierto, y las preferencias cambian la visibilidad, el orden y los valores. Las preferencias se manejaron por accesibilidad, sin el mouse.

**Estado 11c (2026-11-29):** completada. `list`, `get`, `watch` y `export` avisan por la salida de error de cada patrón que no coincide con ninguna métrica, con un arreglo probable si lo hay: el grupo más parecido (`mem.*` → `memory.*`, `memroy.used` → `memory.used`) o un comodín en medio (`gpu.temp` → `gpu.*.temp`). Si ninguno coincide, es un error (salida 1); si alguno sí, se muestran sus valores y la salida es 0. `watch` sin patrones no avisa de lo que el equipo no tiene.

**Fase 11 completada.**

### Fase 12 — Lista para publicar

Revisión de lo que faltaba para publicar, en cuatro partes:

- **12a — Identificadores propios** ([ADR 0027](adr/0027-identifiers.md)): del dominio `hwpulse.dev`, que no es del proyecto, a `io.github.NoeOnDev.HwPulse` y `hwpulse@noeondev.github.io`.
- **12b — Un paquete por componente** ([ADR 0028](adr/0028-packages.md)): daemon, servicio con privilegios, terminal, app y extensión se instalan por separado; `hwpulse` los instala todos. Una etiqueta de versión compila los paquetes y los deja en un borrador en GitHub.
- **12c — Inglés y español** ([ADR 0029](adr/0029-translations.md)): los textos van en inglés en el código y su traducción al español en catálogos PO.
- **12d — GNOME 46 a 50** ([ADR 0030](adr/0030-shell-versions.md)): la extensión declara las versiones en las que se probó.

**Estado 12a (2026-11-29):** completada. Cambian los nombres del bus, las interfaces y las rutas de D-Bus, el id de la app y de sus ajustes y el de la extensión; no cambian los binarios, las unidades ni `~/.config/hwpulse`.

**Estado 12b (2026-11-29):** completada.
- **Seis paquetes** armados con `dpkg-deb` por `scripts/build-deb.sh`; `cargo-deb` deja de usarse. `scripts/pack-extension.sh` arma el zip de la extensión sola.
- **La app lleva sus iconos**, que antes tomaba de la carpeta de la extensión.
- **Probado en contenedores limpios:** en Ubuntu 24.04, `hwpulse-daemon` y `hwpulse-cli` se instalan sin GTK ni libadwaita y sin crear el usuario del servicio con privilegios; los seis paquetes se instalan, se quitan y se purgan sin errores en Ubuntu 24.04 y 26.04.
- **Probado en el equipo de referencia:** quitar el paquete único anterior e instalar los seis nuevos. El daemon, el servicio con privilegios (17 W por RAPL) y la terminal funcionan con los identificadores nuevos.
- **Fallo corregido:** al quitar el paquete e instalarlo de nuevo en la misma sesión, la unidad del daemon quedaba enmascarada hasta volver a entrar: el script de instalación recargaba los gestores de usuario antes de quitar la máscara que deja la desinstalación. Ahora la quita primero, y al desinstalar se detiene el daemon de las sesiones abiertas.
- **Sin probar:** el flujo de GitHub, que corre por primera vez con la primera etiqueta.

**Estado 12c (2026-11-29):** completada.
- **Rust:** 418 textos en `crates/hwpulse-i18n/po/es.po`, incrustados en los binarios; el idioma sale del entorno de la sesión.
- **Extensión:** 82 textos en `extension/po/es.po`, con el gettext de GNOME.
- **Las pruebas fallan** si un texto no tiene traducción o si sobra una.
- **La app reconoce en cualquier idioma** los tres estados que el daemon manda como texto (interfaz de red desconectada, autoprueba en curso y ajuste bloqueado por los perfiles internos).
- **Probado** en el GNOME Shell aislado del equipo de referencia, en español y en inglés: la barra, el menú, las preferencias de la extensión, la app y la terminal. En español se ve igual que antes.
- **Cambia** el id de un dispositivo USB sin nombre, que salía del texto en español: ahora es `usb_device_<fabricante>_<producto>` en cualquier idioma.

**Estado 12d (2026-11-29):** completada. La extensión carga, muestra la barra y el menú, abre sus preferencias y se desactiva y reactiva sin errores en GNOME Shell 46.0, 47.10, 48.8, 49.0 y 50.1, en contenedores. La app instalada se busca ahora con `Shell.AppSystem`.

**Fase 12 completada.** El icono propio llegó con la revisión final ([ADR 0031](adr/0031-final-review.md)). El README para quien llega de fuera está en inglés (`README.md`) con su versión en español (`README.es.md`) y sus capturas en `docs/media/`; el video de demostración se monta con `tools/demo-video/`. La versión 0.1.0 se publicó en GitHub el 2026-11-29, y el video está en el README. Los paquetes de cada versión se publican además en un repositorio APT propio ([ADR 0032](adr/0032-apt-repository.md)), para instalar con `sudo apt install hwpulse` y recibir las actualizaciones. La app lleva sus metadatos AppStream (`packaging/metainfo/`), desde la versión 0.1.1.

### Mejoras sueltas

**Discos, sensores y GPU conectados en caliente (2026-11-29):** completada ([ADR 0026](adr/0026-hotplugged-devices.md)). udev avisa también de `block`, `hwmon` y `pci`, y los proveedores de discos, temperaturas NVMe, sensores y GPU vuelven a buscar. Existen aunque al arrancar no encuentren nada, y lo que se queda conserva lo que sabían de ello (los contadores de un disco, la última lectura de un SSD, que así no se despierta).

### Fase 13 — De vuelta al núcleo

**Completada (2026-12-17), versión 0.2.0** ([ADR 0033](adr/0033-back-to-the-core.md)). HwPulse se queda con lo que dice cómo va el equipo: procesador, memoria, gráficos, almacenamiento, sensores y batería, con sus alertas.

- **Se quitaron** los periféricos (baterías y ajustes Logitech), Bluetooth, pantallas, dispositivos USB y PCI, audio, red, sistema y firmware, los módulos de memoria y el botón de la autoprueba SMART: 134 de los 238 valores del equipo de referencia y unas 5,200 líneas de proveedores.
- **Con ellos se fueron** la regla udev que daba acceso a los nodos `hidraw`, la dependencia de PipeWire, `libclang` para compilar, el comando `hwpulse peripherals` y `hwpulse selftest`, seis páginas de la app y la fila de periféricos del menú.
- **No cambia** lo que cuesta al ejecutarse, que ya era casi nada: lo que nadie miraba no se leía.

### Pendiente sin fase

- **Publicación:** la extensión 0.1.1 se envió a extensions.gnome.org el 2026-11-29 y sigue en revisión; la 0.2.0 habrá que enviarla también. Volver a grabar el video de demostración, que mostraba páginas que ya no existen ([ADR 0033](adr/0033-back-to-the-core.md)).
- **Traducciones:** la ayuda de `hwpulse --help` sigue solo en inglés ([ADR 0029](adr/0029-translations.md)); comprobar las traducciones de la extensión en GNOME 47 a 50 en un equipo real ([ADR 0030](adr/0030-shell-versions.md)).
- **Con otro hardware:**
  - la zona `psys` con batería (Fase 4);
  - un equipo AMD real: CPU, GPU y el consumo del CPU por RAPL de AMD en el servicio con privilegios ([ADR 0009](adr/0009-second-vendor-amd.md)).
- **App:** colorear la línea de las gráficas al cruzar el umbral de su alerta ([ADR 0015](adr/0015-chart-design.md)).
- **Alertas:** los apagados inesperados se recuerdan por el nombre del disco (`nvme0n1`), así que dos SSD NVMe que cambian de orden al arrancar podrían dar un aviso falso ([ADR 0021](adr/0021-correct-behaviour.md)).

## Pruebas

- **Unitarias** con fixtures reales de este equipo: cada proveedor lee de un directorio raíz configurable.
- **Integración D-Bus** con `dbus-run-session`.
- **Rendimiento**: script que deja el daemon corriendo 10 minutos y mide CPU, RAM y despertares (con `/proc/<pid>/stat` y `turbostat`).
- **Extensión**: pruebas manuales en X11 (recarga con Alt+F2 → `r`) y en un GNOME Shell anidado.

## Riesgos

| Riesgo | Mitigación |
|---|---|
| La API de extensiones cambia en cada versión de GNOME | Extensión mínima; toda la lógica en el daemon |
| El panel de Zorin no es el de GNOME estándar | Validarlo en la fase 2, antes de invertir en la interfaz de la barra |
| NVML depende de la versión del driver | Cargar NVML de forma dinámica y degradar con elegancia si falla |
| El driver i915 podría pasar a `xe` en futuros kernels | Proveedor de iGPU detrás del trait; detectar el driver al arrancar |
| Funciones HID++ del MX Master 4 sin documentar (háptica) | Empezar por lo que solaar ya identifica; el resto como experimental |
| `pipewire-rs` es complejo | Alternativa: protocolo de Pulse (`libpulse-binding`), que PipeWire también ofrece |
| Fallos en el servicio con privilegios | Rust, solo lectura, capacidades mínimas, aislamiento de systemd y activación bajo demanda |
