# 0026 — Discos, sensores y GPU conectados en caliente

**Estado:** Aceptada · 2026-11-29 · Resuelve un punto pendiente del [ADR 0021](0021-correct-behaviour.md) (dispositivos que llegan después) y sigue las reglas del [ADR 0019](0019-hardware-left-alone.md) (dejar en paz al hardware)

## Contexto

El daemon busca el hardware al arrancar. Desde el [ADR 0021](0021-correct-behaviour.md), udev le avisa cuando llegan o se van interfaces de red, pantallas o dispositivos USB y PCI, y esos proveedores vuelven a buscar. Los demás no:

- un disco USB o una tarjeta SD conectados después no aparecían hasta reiniciar el daemon;
- tampoco aparecían los chips de sensores de un controlador de ventiladores USB o de una GPU externa, ni la propia GPU;
- un proveedor que no encontraba nada al arrancar ni siquiera existía, así que no había quién buscara después. Por ejemplo, en un equipo sin GPU AMD no había proveedor `amdgpu`.

## Decisión

**udev avisa de tres subsistemas más:** `block` (discos), `hwmon` (chips de sensores) y `pci` (una GPU detrás de Thunderbolt), cada uno con su contador, como ya pasaba con la red.

**Un envoltorio común, `Rediscovered`,** para los proveedores de dispositivos que van y vienen:

- **Existe aunque al arrancar no haya encontrado nada**, y así puede encontrar después.
- **Vuelve a buscar cuando cambia uno de los subsistemas que vigila:**

  | Proveedor | Subsistemas |
  |---|---|
  | discos | `block` |
  | temperaturas NVMe | `block` y `hwmon` |
  | sensores | `hwmon` |
  | iGPU Intel | `drm` |
  | GPU AMD | `drm` |
  | GPU NVIDIA | `drm` y `pci` |

- **Solo reemplaza la búsqueda anterior si cambian las métricas.** Un aviso que no cambia nada (una partición, el dispositivo *loop* de un snap, un monitor que se conecta a la GPU) no hace que los clientes se reconstruyan.
- **Los dispositivos que se quedan conservan lo que el proveedor sabía de ellos** (`Adopt`):
  - cada disco, sus contadores y la hora de su última lectura, para que su siguiente tasa cubra todo el tiempo desde entonces;
  - cada SSD NVMe, su última lectura, su actividad y sus temperaturas. Un proveedor nuevo lee la temperatura en su primera lectura, y esa lectura manda un comando que despierta al SSD.
  - Los sensores y las GPU empiezan de cero: como mucho hacen una lectura de más de un dispositivo que ya está despierto. Uno dormido nunca se lee.

**SMART sigue con UDisks2**, que ya avisaba cuando llega o se va un disco, pero aplica la misma regla: solo anuncia un cambio cuando cambian sus métricas. UDisks2 también avisa de cada partición, cada sistema de archivos y cada montaje; en una prueba con una memoria USB eran unos 20 anuncios que no cambiaban nada.

**Buscar de nuevo lee lo mismo que al arrancar:** nombres, etiquetas y listas de archivos, nunca un valor. Así no despierta ningún dispositivo ([ADR 0019](0019-hardware-left-alone.md)).

**Sin udev** (una fixture, o sin acceso a su socket) todo se busca una sola vez, como antes.

**El registro** de arranque nombra aparte a los proveedores que esperan un dispositivo (`waiting=amdgpu`), y una línea `devices changed` marca cada cambio real.

## Consecuencias

- Un disco USB, una tarjeta SD o una GPU externa aparecen en unos segundos al conectarlos, y desaparecen al quitarlos.
- La app, la barra y las alertas los toman con el mismo aviso `MetricsChanged` que ya existía. Las alertas vuelven a resolver sus reglas, así que la temperatura de un SSD nuevo también se vigila.
- `hwpulse stats` puede mostrar proveedores con 0 métricas: son los que esperan un dispositivo y no leen nada.
- Sin resolver: la lista de dispositivos PCI de la página Dispositivos solo se rehace con los avisos USB.

## Alternativas descartadas

- **Reiniciar todos los proveedores con cualquier aviso:** perdería los contadores y las lecturas guardadas, y despertaría al SSD con cada partición o cada monitor.
- **Que el daemon cree los proveedores que faltan al llegar un aviso:** duplicaría lo que cada proveedor ya sabe hacer al arrancar. Con el envoltorio, el proveedor es el mismo de siempre.
- **Vigilar el subsistema `nvme`:** sus avisos llegan junto con los de `block` y `hwmon`, que ya bastan.
