# 0021 — Errores de comportamiento: arranque con la sesión, alertas, valores actuales y dispositivos que llegan después

**Estado:** Aceptada · 2026-11-28 · Cambia el [ADR 0006](0006-alerts.md) (alertas), el [ADR 0014](0014-ui-coherence.md) (colores de la barra) y el [ADR 0017](0017-panel-that-fits.md) (sin daemon)

## Contexto

La revisión de punta a punta encontró errores que no dañan el hardware ([ADR 0019](0019-hardware-left-alone.md)) ni gastan de más ([ADR 0020](0020-no-reads-nobody-needs.md)), pero hacen que HwPulse diga o haga algo equivocado:

- **El daemon no arrancaba con la sesión.** El paquete instalaba la unidad de usuario sin activarla, así que solo arrancaba cuando un cliente lo pedía por D-Bus. Sin la extensión no había alertas, al contrario de lo que dicen ARCHITECTURE.md y el ADR 0006. Además, la extensión creaba su proxy permitiendo la activación y pedía la lista de métricas al activarse, así que un daemon parado a mano volvía a arrancar al desbloquear la pantalla. Eso contradice el ADR 0017.
- **Alertas:**
  - La de batería baja de un periférico volvía a avisar en cada reconexión, porque el estado se creaba de nuevo.
  - Tras cada reinicio del daemon (cada actualización del paquete) se repetían los avisos que deberían salir una sola vez: desgaste y salud del SSD.
  - Las alertas usaban el reloj de pared: un ajuste de hora hacia atrás las silenciaba, y uno hacia delante disparaba al momento una que estaba esperando.
  - «60 s seguidos» no tenía en cuenta los huecos: una lectura a 88 °C y otra una hora después disparaban la alerta.
  - Si fallaba el guardado, desactivar una regla no surtía efecto.
- **Valores viejos presentados como actuales.** El daemon enviaba el último valor de cada métrica suscrita aunque su proveedor no lo hubiera vuelto a dar. Con la GPU dormida, la app y el menú mostraban como actuales la temperatura y la potencia de antes de dormirse.
- **Lecturas equivocadas:**
  - el uso por hilo de la CPU se emparejaba por posición: con un hilo desconectado, cada hilo mostraba el uso del siguiente;
  - la primera tasa tras horas sin suscripción (CPU, disco, red, iGPU) era la media de todo ese tiempo;
  - los procesos setuid propios aparecían como de root, y los de nombre no UTF-8 desaparecían de la lista;
  - podía elegirse una retroiluminación inactiva, y dos `HDMI-A-1` de tarjetas distintas compartían id, así que se perdía uno;
  - las listas de DPI con varios rangos se leían mal;
  - los colores de la barra marcaban temperaturas que ninguna alerta vigila (núcleos, unión de la GPU);
  - el cálculo de «+N» no tenía en cuenta el dock;
  - las duraciones salían como «1 h 60 min».
- **Cosas que no se recuperaban:**
  - la app no se enteraba de un reinicio del daemon y la página se quedaba congelada;
  - cambiar el intervalo en Procesos congelaba la lista;
  - el proveedor del servicio con privilegios no lo volvía a intentar tras un fallo al arrancar;
  - el daemon seguía vivo después de cerrarse su bus;
  - las interfaces de red conectadas después de arrancar (USB Ethernet, el celular compartiendo conexión, una VPN) no aparecían.

## Decisión

**El daemon arranca con la sesión gráfica.** El paquete activa la unidad de usuario con `deb-systemd-helper --user`. Solo lo hace en la primera instalación, así que un `disable` posterior se respeta, y al desinstalar la enmascara. La extensión ya no arranca el daemon: construye su proxy sin activación y, si al activarse no hay daemon, espera a que aparezca. Abrir su menú sigue pidiéndolo, porque es una acción del usuario.

**Alertas:**

- Las alertas que se han disparado y no se han recuperado se guardan con los contadores (`counters.toml`, como `rule:métrica`), y solo cuando cambian. Al reiniciar el daemon o al reconectarse el periférico siguen disparadas y no se repiten; al recuperarse se borran. Cambiar una regla las olvida.
- Los tiempos son los del reloj monótono del planificador.
- La espera de «N segundos seguidos» vuelve a empezar si dos lecturas están separadas por más de 30 s.
- Una regla cambiada se aplica aunque falle el guardado, y una elección igual a la actual no se escribe.

**Solo valores actuales:** una muestra lleva únicamente los valores que dio la última lectura de su proveedor. El último valor sigue disponible para quien lo pida (`GetSnapshot`, las alertas), pero no se presenta como actual. Con la GPU dormida, su temperatura sale de la muestra: la gráfica deja un hueco con «sin lectura» y el menú oculta su barra.

**Lecturas:**

- El uso por hilo se empareja por número de CPU.
- Los proveedores de tasas olvidan sus contadores al liberarse, así la primera tasa tras una pausa sale de dos lecturas seguidas.
- El usuario de un proceso cuyo directorio es de root se lee de su línea `Uid:`, una sola vez por proceso, y un nombre no UTF-8 se convierte en vez de descartarse.
- La retroiluminación se elige por tipo, como hace el escritorio: `firmware`, luego `platform`, luego `raw`.
- Dos conectores con el mismo nombre llevan la tarjeta en su id; uno solo conserva el suyo.
- Las listas de DPI se leen en orden y cada rango se expande entre sus vecinos, como hace solaar.
- Los colores siguen exactamente los patrones de las reglas.
- «+N» reparte el panel como el `panel.js` de Ubuntu, con el desplazamiento del dock.
- Las duraciones se redondean antes de separar horas y minutos.

**Recuperación:**

- La app vuelve a suscribirse cuando el daemon cambia de dueño en el bus.
- Procesos vuelve a consultar al cambiar el intervalo.
- Si la app cambia de página mientras espera, se queda la página nueva.
- El servicio con privilegios se vuelve a intentar a los 60 s, luego a los 5 min y como mucho cada 30 min.
- El daemon termina cuando se cierra su bus de sesión.
- udev avisa también de las interfaces de red, y los proveedores de red las vuelven a buscar; las que ya estaban conservan sus contadores.
- `hwpulse watch` avisa de un silencio largo (pantalla bloqueada, batería) y sigue esperando, en vez de salir a los 30 s.

## Consecuencias

- Las alertas funcionan sin la barra ni la app. Las instalaciones existentes activan la unidad al actualizar el paquete, porque nunca la habían activado ni desactivado.
- Un daemon parado con `systemctl --user stop` sigue parado tras bloquear y desbloquear la pantalla, hasta que se abre el menú o empieza otra sesión.
- `counters.toml` gana la lista de alertas disparadas: una escritura cuando una alerta se dispara o se recupera.
- Sin resolver: la referencia de apagados inesperados sigue identificando el disco por su nombre de bloque. En un equipo con dos NVMe que intercambian el orden entre arranques puede dar un aviso falso. Identificarlos por número de serie exige que el proveedor lo lea, y hoy se descarta a propósito para no exponerlo.
- Sin resolver: los discos, chips hwmon y GPU conectados en caliente siguen sin aparecer hasta reiniciar el daemon. Solo la red se redescubre.

## Alternativas descartadas

- **`systemctl --global enable` en cada instalación:** volvería a activar la unidad a quien la desactivó. `deb-systemd-helper` lleva la cuenta.
- **Que la extensión siga arrancando el daemon al activarse:** es lo que deshacía un `stop` manual.
- **Recordar el estado de las alertas solo en memoria durante una hora:** no sobrevive a un reinicio del daemon, que es justo cuando se repetían los avisos persistentes.
- **Caducar los valores por antigüedad:** un sensor lento (SMART cada 10 min) quedaría sin valor entre lecturas. Lo que dice si un valor es actual es si la última lectura lo dio, no su edad.
