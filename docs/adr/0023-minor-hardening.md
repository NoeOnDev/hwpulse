# 0023 — Mejoras menores: límites por cliente, menos registro, menos permisos y el acceso a los periféricos

**Estado:** Aceptada · 2026-11-28 · Completa el [ADR 0002](0002-dbus-subscriptions.md) (suscripciones), el [ADR 0010](0010-logitech-receivers.md) (regla udev), el [ADR 0012](0012-processes.md) (permisos del servicio con privilegios) y el [ADR 0017](0017-panel-that-fits.md) (barra que cabe)

## Contexto

Lo último de la revisión de punta a punta ([ADR 0019](0019-hardware-left-alone.md) a [ADR 0022](0022-fine-performance.md)) son detalles que no fallan hoy, pero cuestan algo o pueden confundir:

- **Sin límites por cliente.** Un cliente podía crear suscripciones sin fin, o una con miles de ids, y cada una cuesta trabajo en cada ciclo.
- **`NameOwnerChanged` entero.** El daemon recibía cada cambio de nombre del bus de sesión, aunque solo le interesan los clientes que se van, y copiaba el nombre en cada señal.
- **Documentación desfasada.** La tabla de `hwpulse-proto` daba la firma antigua de `GetProcesses`, sin el proceso padre ni la aplicación.
- **El registro, que llega al SSD:**
  - UPower ausente dejaba una línea `warn` cada 30 s;
  - sin UPower o sin perfiles de energía, el daemon dejaba una línea `info` cada 5 min;
  - cada arranque escribía 18 líneas «provider ready». En una semana de desarrollo fueron 788.
- **La extensión:**
  - el margen que evita que un grupo oculto tras «+N» parpadee era de 24 píxeles físicos, la mitad en una pantalla con escala 2;
  - abrir la app en una página lanzaba su ejecutable a mano, sin su archivo `.desktop`: sin aviso de arranque ni su icono en el dash.
- **La app no recibía la página de un segundo lanzamiento por el entorno.** Lee `HWPULSE_PAGE` de quien la lanza, pero GLib solo envía a la instancia abierta los argumentos, no el entorno, salvo que se lo pida. Hasta ahora no se notaba porque el menú pasaba la página como argumento.
- **Permisos del servicio con privilegios.**
  - Conservaba `CAP_DAC_READ_SEARCH` y `CAP_PERFMON` toda su vida, aunque desde el [ADR 0022](0022-fine-performance.md) solo los usa para abrir sus fuentes al arrancar.
  - Soltaba `CAP_SYS_PTRACE` ya dentro del runtime de Tokio. Las capacidades son de cada hilo, así que un hilo creado antes las habría conservado.
- **La regla udev de Logitech** da al usuario de la sesión el nodo `hidraw` de mouses y teclados. Ese nodo lleva también las teclas que se presionan, y eso no estaba escrito en ninguna parte.
- **«Se guarda la configuración aunque no cambie»** ya estaba resuelto: desde el [ADR 0021](0021-correct-behaviour.md), cada guardado comprueba antes si algo cambió.

## Decisión

**Límites:** como mucho 32 suscripciones por cliente y 1024 ids por petición, más de las que ofrece cualquier equipo. Pasarse de suscripciones devuelve `LimitsExceeded`, y pasarse de ids, `InvalidArgs`. `GetSnapshot` atiende los primeros 1024 ids.

**Solo las salidas:** el daemon se suscribe a `NameOwnerChanged` con `arg2=''` (sin dueño nuevo), y el bus deja de despertarlo cuando aparece un nombre. Comprobado con `dbus-monitor`: con esa regla llegan las salidas y no las llegadas.

**La tabla de `hwpulse-proto` se comprueba:** una prueba del daemon compara cada miembro y su firma con la introspección de la interfaz. La prueba falla si se vuelve a poner la firma antigua.

**Registro:**

- Los reintentos de UPower y de los perfiles de energía avisan una vez a nivel `info` y después solo en `debug`, como ya hacían logind, fwupd, BlueZ, PipeWire y NVML. La función que lo hace, `log_unavailable`, pasa a ser pública en `hwpulse-providers`, y el daemon la usa también para logind.
- Los proveedores encontrados salen en una sola línea, «providers found»; los detalles de cada uno pasan a `debug`.

**Extensión:**

- El margen se mide en píxeles lógicos y se multiplica por la escala de la pantalla, como hace el propio GNOME Shell.
- La app se abre siempre desde su `.desktop`. La página va en el entorno del lanzamiento (`HWPULSE_PAGE`). La app pide a GLib que un segundo lanzamiento envíe su entorno (`SEND_ENVIRONMENT`), así que la página llega también con la app ya abierta. Comprobado: con la app abierta, un lanzamiento con «storage» y otro con «gpu» la cambian de página, y uno sin página la deja donde estaba.

**Permisos:** el servicio suelta las capacidades al terminar de abrir sus fuentes, antes de crear el runtime y de conectarse al bus:

- `CAP_PERFMON` siempre;
- `CAP_DAC_READ_SEARCH` y `CAP_SYS_PTRACE`, salvo que esté activa la E/S de los procesos del sistema. El `/proc/<pid>/io` de otro usuario es `0400` y necesita las dos.

**La regla udev se documenta, no se acota.** El acceso se limita al usuario de la sesión activa (`uaccess`), como hace solaar. Su comentario y el README avisan de que el nodo lleva las teclas que se presionan y explican cómo quitar el acceso: enmascarar la regla con `ln -s /dev/null /etc/udev/rules.d/60-hwpulse-logitech.rules` y reiniciar. A cambio se pierden la batería por HID++ y los ajustes de los periféricos. Con solaar instalado no basta: su regla (`60-solaar.rules`) da el mismo acceso a todos los nodos `hidraw` de Logitech, receptores incluidos.

## Consecuencias

- Un cliente en bucle se queda en 32 suscripciones, y el daemon no se despierta por los programas que se conectan al bus.
- Cada arranque deja una línea de proveedores en vez de 18. Un servicio que falta deja una sola línea, no una cada pocos minutos.
- Con la opción de procesos del sistema desactivada, el servicio con privilegios sirve peticiones sin ninguna capacidad. Con ella activa, solo conserva las dos que necesita la lista de procesos.
- En X11, cualquier programa de la sesión puede leer el teclado de todos modos; en Wayland, la regla sí da a los programas de la sesión algo que no tenían. Por eso se explica cómo quitarla.

## Alternativas descartadas

- **Acotar la regla udev por driver:** el MX Keys Mini usa `hid-vivaldi`, no `logitech-hidpp-device`. Se quedaría fuera.
- **Acotarla mirando el descriptor HID** (si el dispositivo habla HID++): udev tendría que ejecutar un programa por cada nodo `hidraw`, y el nodo seguiría llevando las teclas que se presionan.
- **Soltar `CAP_DAC_READ_SEARCH` también con la opción activa:** dejaría de poder abrir el `io` de otros usuarios.
