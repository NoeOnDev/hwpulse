# 0020 — Ninguna lectura que nadie necesite

**Estado:** Aceptada · 2026-11-28 · Completa las reglas 4, 5 y 11 del [ADR 0004](0004-performance-rules.md) y el [ADR 0002](0002-dbus-subscriptions.md) (suscripciones)

## Contexto

La revisión de punta a punta ([ADR 0019](0019-hardware-left-alone.md) recoge la parte de hardware) encontró trabajo que no veía nadie:

- **Pantalla bloqueada.** La regla «con la pantalla bloqueada se pausan los niveles rápidos» no estaba implementada. La app solo se pausaba al minimizarse, algo que en Wayland nunca ocurre (GTK no informa de ese estado). Con el Resumen abierto, la noche bloqueada costaba 13 despertares por segundo.
- **Suscripciones huérfanas.**
  - En el daemon: si un cliente se iba justo al suscribirse, su suscripción quedaba viva y leyendo hasta reiniciar el daemon. Comprobado ejecutándolo.
  - En la extensión: una suscripción solo se guardaba al llegar la respuesta, así que no se podía cancelar mientras tanto. Abrir el menú con el daemon caído dejaba dos suscripciones del resumen, y la que sobraba seguía leyendo cada segundo con el menú cerrado.
  - También en la extensión: una respuesta que llegaba tras desactivarla no se cancelaba.
- **Lecturas dobles.** La app y el menú piden un `GetSnapshot` (valores al momento) y después se suscriben. El daemon leía en el snapshot, volvía a leer al suscribirse, y entre una cosa y otra descargaba NVML: 5 ms y 19 MB de ida y vuelta en cada cambio de página.
- **Muestras repetidas o vacías.**
  - Las páginas de datos lentos o fijos (Sistema, Dispositivos) recibían una muestra cada 0,5 s con los mismos valores.
  - Una suscripción sin valores (un periférico desconectado) recibía muestras vacías.
  - Cada suscripción iba a su propio ritmo: la barra y el menú, abiertos con 0,4 s de diferencia, sumaban 2 despertares por segundo en vez de 1.
- **Los grupos ocultos tras «+N»** seguían suscritos, y podían ser la única razón para consultar una GPU cada segundo.
- **Reglas sin implementar:** no había *timer slack* (regla 4), y el coste de cada proveedor se medía pero nadie lo usaba (regla 11).
- **Proveedores que se despertaban sin motivo:**
  - el del servicio con privilegios tenía un temporizador propio de 1 s, y tras una pausa servía la potencia de hacía minutos como actual;
  - durante un escaneo Bluetooth, BlueZ se releía entero cada 250 ms por la intensidad de señal de dispositivos que no son nuestros;
  - cada evento USB volvía a leer `usb.ids` y `pci.ids` (2 MB) en el hilo principal del daemon, con el estado bloqueado, y avisaba a los clientes aunque no hubiera cambiado nada.
- **Una notificación atascada** congelaba el planificador, porque se esperaba su respuesta sin límite.

## Decisión

**Con la pantalla bloqueada no se lee nada para los clientes.** El daemon sigue el `LockedHint` de la sesión gráfica en logind (la sesión `Display` de `user/self`, porque el daemon, como servicio de usuario, no pertenece a ninguna). GNOME Shell lo activa al bloquear y lo quita al desbloquear. Mientras está activo, el daemon retiene las suscripciones de los clientes: ni lecturas ni señales. Las reglas de alerta siguen leyéndose. Comprobado en el equipo de referencia con dos bloqueos seguidos: el daemon siguió los dos al momento. Sin logind, o sin sesión gráfica, la pantalla cuenta como desbloqueada.

**La app se pausa en cuanto su página no se ve:**

- minimizada (X11);
- *suspended*, el estado con que GTK informa en Wayland de una ventana minimizada, en otro espacio de trabajo o tapada;
- estrecha y mostrando la barra lateral en vez de la página.

**Suscripciones que no se pierden:**

- El daemon recuerda los últimos 64 clientes que dejaron el bus (los nombres únicos no se reutilizan) y rechaza sus suscripciones.
- En la extensión, `subscribe()` devuelve la suscripción al momento, antes de la respuesta, así que siempre se puede cancelar, y no se envía otra mientras una está en camino.
- Una respuesta que llega tarde se cancela a través del mismo proxy que la pidió.

**Una sola lectura:**

- Si el proveedor de una suscripción nueva se leyó hace menos de un intervalo (el snapshot de justo antes), no se vuelve a leer: la primera muestra sale enseguida con ese valor.
- Un proveedor que nadie lee conserva sus recursos (NVML) 5 s antes de liberarlos, así un cambio de página o un snapshot seguido de una suscripción no lo descargan y lo cargan de nuevo.

**Muestras solo con algo que decir:**

- Una suscripción se envía como mucho al ritmo de la métrica más rápida que contiene. Una página de datos lentos pedida cada 0,5 s recibe una muestra cada 10 s, igual que la lectura.
- Una muestra sin valores no se envía.
- Todos los plazos, de lecturas y de envíos, caen en una misma cuadrícula: múltiplos de su intervalo desde un origen común. Así 1 s y 0,5 s comparten despertar.

**En la barra solo se lee lo visible:** los grupos ocultos tras «+N» salen de la suscripción y vuelven a ella cuando caben. Mientras tanto conservan su último texto, porque es con él con lo que se mide si vuelven a caber.

**Reglas 4 y 11:**

- Las dos unidades de systemd llevan `TimerSlackNSec=50ms`, el mismo margen con el que el planificador ya agrupa lo que vence a la vez.
- Un proveedor que pasa cinco lecturas seguidas por encima del presupuesto de su nivel se lee a la mitad de ritmo, y vuelve al suyo tras cinco lecturas por debajo de la mitad del presupuesto. Los presupuestos son: rápido 2 ms, barra y eventos 5 ms, medio 10 ms, lento 50 ms. El cambio queda en el registro.

**Proveedores:**

- El del servicio con privilegios pide una vez por cada lectura del planificador, sin temporizador propio, y no sirve un valor de más de 3 s.
- BlueZ solo se relee por un cambio de algo que HwPulse muestra: las propiedades que lee, de adaptadores, dispositivos emparejados y transportes de audio, o un dispositivo que pasa a estar emparejado. La intensidad de señal de un dispositivo cercano no cuenta.
- Los nombres de `usb.ids` se buscan una vez por dispositivo y se guardan. La lista PCI se lee al arrancar (los eventos que se vigilan son USB). Un evento que no cambia la lista de dispositivos ya no avisa a los clientes.

**Notificaciones:** como mucho 2 s de espera al servidor de notificaciones; si no responde, el aviso se pierde y las lecturas siguen.

## Consecuencias

- Con la pantalla bloqueada, la app abierta no cuesta nada; las alertas siguen funcionando. Una pantalla que solo se apaga, sin bloquearse, no cuenta: logind no lo sabe, y en GNOME apagarse por inactividad suele llevar al bloqueo.
- Una página de la app con datos lentos deja de recibir muestras repetidas. El daemon envía menos señales y la extensión hace menos trabajo dentro del compositor.
- La cuadrícula común puede adelantar la primera muestra periódica de una suscripción nueva (la primera de todas sale al momento). Ninguna sale nunca más rápido que su intervalo.
- El rendimiento de cada proveedor sigue visible en `hwpulse stats`. Que un proveedor esté funcionando a ritmo reducido solo consta en el registro: `GetProviderStats` no cambia de firma.
- Un dispositivo PCI conectado en caliente (Thunderbolt) no aparece hasta reiniciar el daemon, como antes: nunca hubo un aviso para ellos.

## Alternativas descartadas

- **Que los clientes dejen de pedir el snapshot:** la primera muestra puede llegar antes que la respuesta a `Subscribe`, y el cliente aún no sabría que es suya. Es más sencillo que el daemon no repita la lectura.
- **Pausar solo los niveles rápidos con la pantalla bloqueada,** como decía el plan: nadie ve ninguna de las métricas de los clientes, sean del nivel que sean.
- **El interfaz del salvapantallas de GNOME** (`org.gnome.ScreenSaver`, `GetActive` y `ActiveChanged`), que también diría «apagada». En el equipo de referencia (GNOME 46 en X11), durante un bloqueo completo solo emitió `WakeUpScreen` al desbloquear, nunca `ActiveChanged`. Además, su nombre en el bus pertenece a un proceso auxiliar que se arranca bajo demanda, y HwPulse no arranca servicios ([ADR 0019](0019-hardware-left-alone.md)).
- **Omitir una muestra cuando sus valores no cambian:** las gráficas rápidas de la app dibujan un punto por muestra, y una línea plana es un dato.
