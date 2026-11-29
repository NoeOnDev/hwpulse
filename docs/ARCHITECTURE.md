# Arquitectura de HwPulse

Este documento describe **cómo está organizado el código y qué reglas lo mantienen así**. El *qué* y el *cuándo* están en [PLAN.md](PLAN.md); el *por qué* de cada decisión importante, en [adr/](adr/).

## Procesos

| Proceso | Crate | Bus | Privilegios | Ciclo de vida |
|---|---|---|---|---|
| Daemon de usuario | `hwpulsed` | Sesión | Ninguno | `systemd --user`, siempre activo con la sesión |
| Servicio de sistema | `hwpulse-privd` | Sistema | Usuario `hwpulse` + capacidades mínimas | Activado por D-Bus; se cierra tras 60 s sin clientes |
| Cliente de terminal | `hwpulse-cli` (binario `hwpulse`) | Sesión | Ninguno | Bajo demanda |
| App de escritorio | `hwpulse-app` | Sesión | Ninguno | Bajo demanda, instancia única |
| Extensión | `extension/` (GJS) | Sesión | Ninguno | Dentro de GNOME Shell |

Cada proceso se instala con su propio paquete ([ADR 0028](adr/0028-packages.md)); los tres clientes solo necesitan al daemon.

## Capas y dependencias entre crates

```
                      hwpulse-core          (modelo de dominio, sin I/O)
                     ▲     ▲      ▲
                     │     │      │
       hwpulse-providers   │   hwpulse-proto   (contrato D-Bus)
                ▲          │      ▲   ▲   ▲
                │          │      │   │   │
             hwpulsed ─────┴──────┘   │   │
             hwpulse-privd ───────────┘   │
                          hwpulse-cli, hwpulse-app

       hwpulse-i18n   (textos y traducciones; sin dependencias)
         ▲ lo usan hwpulse-providers, hwpulsed, hwpulse-cli y hwpulse-app
```

**Reglas** (se revisan en cada cambio):

1. **`hwpulse-core` no hace I/O.** Sin sysfs, D-Bus, GTK ni async. Solo tipos, unidades, validación y estructuras de datos (ring buffers). Así se prueba sin hardware.
2. **`hwpulse-proto` es el único lugar donde se define el formato D-Bus**: nombres, rutas, interfaces y proxies. La extensión de GNOME replica esos nombres en JavaScript.
3. **Los clientes (`cli`, `app`) dependen solo de `core`, `proto` e `i18n`**, nunca de `providers` ni de los daemons. Hablan con el daemon únicamente por D-Bus.
4. **`hwpulse-providers` no conoce la interfaz del daemon ni el planificador.** Un proveedor solo sabe leer su fuente y devolver métricas. La única excepción es una acción: pedir a UDisks2 la autoprueba SMART ([ADR 0008](adr/0008-preferences-and-self-test.md)). Para él, el servicio con privilegios es una fuente más, como UPower: lo consulta con el proxy de `hwpulse-proto`.
5. **El planificador vive en `hwpulsed`**: decide qué proveedor se lee y cuándo, según las suscripciones activas. Las alertas también viven ahí: son una suscripción interna más, sin señales ([ADR 0006](adr/0006-alerts.md)).
6. **`hwpulse-privd` no depende de `hwpulse-providers`**: su superficie de código debe ser mínima y auditable, porque es el único proceso con privilegios.
7. **Sin dependencias circulares ni atajos**: si dos crates necesitan compartir algo, va a `core` (si es dominio) o a `proto` (si es contrato).
8. **Los textos de la interfaz pasan por `hwpulse-i18n`** ([ADR 0029](adr/0029-translations.md)): inglés en el código, traducciones en `po/`. El crate no depende de nada y solo lee variables de entorno. `hwpulse-core` no lleva textos traducibles y `hwpulse-privd` no muestra nada, así que ninguno de los dos lo usa.

## Modelo de proveedores

Cada fuente de datos implementa el trait `Provider` de `hwpulse-providers`:

| Método | Para qué |
|---|---|
| `metrics()` | Qué métricas ofrece en este equipo (descubiertas al crearlo, por ejemplo cuántos núcleos o qué `hwmon` existen) |
| `tier()` | Su nivel de frecuencia; ningún suscriptor puede leerlo más rápido que el mínimo del nivel |
| `read(wanted, out)` | Lee solo las métricas marcadas en `wanted`, reutilizando archivos abiertos y búferes |
| `refresh()` | Recoge dispositivos conectados en caliente; devuelve `true` si cambió la lista de métricas |
| `release()` | Libera recursos caros cuando nadie lo mira (NVML) |

Las fuentes basadas en eventos (BlueZ, fwupd, PipeWire) usan `snapshot.rs`: una tarea (o un hilo, para PipeWire, que tiene su propio bucle) publica la lista completa de métricas con sus valores cada vez que algo cambia, y el proveedor solo sirve la última. El daemon reconstruye su índice solo cuando cambia la lista, no cuando cambian los valores. La resolución en uso de cada monitor llega igual, por eventos, desde el compositor (`mutter.rs`, [ADR 0018](adr/0018-display-mode-from-compositor.md)): el proveedor de pantallas vuelve a leer sus conectores cuando Mutter avisa de un cambio.

Todas las rutas se resuelven contra un `SysRoot`: `/` en producción, `fixtures/<equipo>/` en las pruebas o con `hwpulsed --sysroot`.

Para agregar hardware nuevo se crea un proveedor nuevo; el resto del sistema no cambia. La condición es usar los **ids comunes**: lo que significa lo mismo se llama igual en todos los fabricantes (`cpu.package.temp`, `gpu.<fabricante><n>.temp`, `gpu.<fabricante><n>.usage`…), así la barra, la app y las alertas no necesitan conocer al fabricante. AMD (`k10temp` y `amdgpu`) se agregó así ([ADR 0009](adr/0009-second-vendor-amd.md)).

## Flujo de datos

1. Un cliente llama a `Subscribe(métricas, intervalo)`.
2. El daemon recalcula qué proveedores hacen falta y en qué nivel.
3. En cada ciclo, el planificador despierta **una sola vez**, lee los proveedores de ese nivel y guarda los valores en el historial.
4. El daemon envía **una señal `Sample` por suscriptor** con todos sus valores.
5. Si el cliente se va del bus, sus suscripciones se cancelan y los proveedores que nadie usa dejan de leerse.

## Convenciones de código

- **Idioma**: identificadores, comentarios, mensajes de log y textos de la interfaz en **inglés**; cada texto de la interfaz lleva su traducción al **español de México** en los catálogos (`crates/hwpulse-i18n/po/es.po` y `extension/po/es.po`, [ADR 0029](adr/0029-translations.md)). La documentación del proyecto, en español de México.
- **Errores**: `thiserror` en las bibliotecas (errores tipados), `anyhow` solo en los `main` de los binarios.
- **Logs**: `tracing`, nunca `println!` en los daemons. Nivel por defecto `info`, configurable con `RUST_LOG`.
- **Sin `unwrap`/`expect`/`panic` fuera de las pruebas.** Un sensor que falla se marca como no disponible; nunca tumba el daemon.
- **`unsafe` prohibido** salvo en módulos concretos que lo necesiten (por ejemplo, la llamada `perf_event_open` en `hwpulse-privd`), cada bloque con un comentario `// SAFETY:` que justifique por qué es correcto.
- **Async**: runtime de Tokio en modo `current_thread` en los daemons. Un solo hilo basta y evita sincronización innecesaria.
