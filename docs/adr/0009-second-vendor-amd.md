# 0009 — Segundo fabricante: AMD, con ids comunes y fixtures sintéticas

**Estado:** Aceptada · 2026-11-27

## Contexto

El objetivo de la Fase 7d es comprobar que la capa de proveedores se puede ampliar de verdad, agregando hardware que no es el del equipo de referencia (Intel con NVIDIA). AMD es el caso natural: CPU con el sensor `k10temp` y GPU con el driver `amdgpu`. Al revisarlo aparecieron dos problemas que ya existían:

- `k10temp` ya se leía, pero producía `cpu.tctl.temp` en lugar de `cpu.package.temp`. En un equipo AMD, la barra, el resumen y la alerta de temperatura del procesador se habrían quedado sin dato sin avisar.
- El proveedor genérico `hwmon` habría leído los sensores de `amdgpu` cada 2 s. Esa lectura saca a una GPU dedicada de su reposo (runtime PM): justo lo que prohíbe el ADR 0004.

No hay hardware AMD disponible para probarlo.

## Decisión

**Ids comunes entre fabricantes.** Lo que significa lo mismo se llama igual, para que la barra, la app y las alertas funcionen sin conocer al fabricante:

- La temperatura del procesador es siempre `cpu.package.temp`. En AMD es `Tdie` si el chip la ofrece (las primeras generaciones de Ryzen suman un desfase a `Tctl`) y `Tctl` en caso contrario. Si existen las dos, `Tctl` se mantiene aparte como `cpu.tctl.temp`.
- Cada CCD de AMD es `cpu.ccd.<n>.temp`; la app los muestra en recuadros, como los núcleos de Intel.
- Las GPU son `gpu.<fabricante><n>.<campo>`, con los mismos campos que NVIDIA cuando significan lo mismo: `state`, `usage`, `mem_bus`, `vram_used`, `vram_total`, `temp`, `power`, `power_limit`, `clock_graphics`, `clock_memory`. AMD agrega `temp_junction` (el punto más caliente), `temp_mem` (temperatura de la VRAM) y `fan`.

**Proveedor `amdgpu`** (`hwpulse-providers/src/amdgpu.rs`):

- Solo lee sysfs: `gpu_busy_percent`, `mem_busy_percent` y `mem_info_vram_*` del dispositivo PCI, más el chip `hwmon` del driver para temperaturas (en m°C), consumo (en µW, `power1_average` o `power1_input` según la generación), frecuencias (en Hz) y ventilador.
- Sin librerías ni root. Cuesta unos 30 µs por lectura de 20 métricas.
- Como con NVIDIA, si `power/runtime_status` dice `suspended`, no lee nada más.
- `hwmon` deja de leer los chips `amdgpu`.
- Con varias GPU AMD (la integrada y la dedicada), las etiquetas llevan "(AMD 1)" y "(AMD 2)" para distinguirlas.

**Fixtures sintéticas.** Se permite una fixture escrita a mano, `fixtures/synthetic-amd-desktop/`, cuando no hay hardware con el que capturarla. Su `MANIFEST` dice que es sintética y de qué documentación del kernel salen los nombres, las unidades y los formatos:

- `Documentation/hwmon/k10temp.rst`
- `Documentation/gpu/amdgpu/thermal.rst`
- `Documentation/gpu/amdgpu/driver-misc.rst`

Sirve para comprobar que el código entiende la estructura, no la exactitud de ninguna lectura.

## Consecuencias

- **Comprobado con la fixture:**
  - Pruebas unitarias.
  - El daemon completo con `--sysroot` en un bus privado (`dbus-run-session`).
  - La app, que muestra las dos GPU y la "Temperatura por CCD".
- **En el equipo de referencia no cambia nada:** mismos proveedores y métricas, y el proveedor `amdgpu` no se activa.
- **Sin probar en hardware AMD real:** quien tenga uno puede validarlo con `scripts/capture-fixtures.sh` y agregar esa captura como fixture real.
- **Agregar otro fabricante cuesta un archivo de proveedor y una línea en `discover()`.** Aquí hicieron falta, además, el ajuste de ids de `k10temp`, la exclusión en `hwmon` y una línea en la app para los recuadros de CCD. Es la señal de que los ids comunes deben fijarse antes de escribir cada proveedor.
- **Pendiente:** el consumo del CPU AMD (RAPL de AMD en `powercap`) en `hwpulse-privd`, que hoy solo se ha probado con Intel.

## Alternativas descartadas

- **Esperar a tener hardware AMD:** la Fase 7d quería validar la arquitectura, y una fixture documentada basta para eso.
- **Ids propios de cada fabricante** (`cpu.tctl.temp`, `gpu.amd0.edge`): obligarían a cada cliente y a cada regla de alerta a conocer a todos los fabricantes.
- **Leer las GPU AMD con una librería** (`libdrm_amdgpu`): sysfs ya da lo necesario sin dependencias nativas y sin cargar nada en memoria.
