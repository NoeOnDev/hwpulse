# 0031 — Revisión final antes de publicar: valores que no son actuales, daemon ausente y retoques de la interfaz

**Estado:** Aceptada · 2026-11-29 · Completa el [ADR 0021](0021-correct-behaviour.md) (valores viejos presentados como actuales) y matiza el [ADR 0028](0028-packages.md) (paquete de la extensión)

## Contexto

Antes de la primera versión se recorrieron de punta a punta la app, la extensión y el CLI, en una sesión aislada con el hardware real, y se leyó el código de los tres clientes. No apareció nada que dañe el hardware ni gaste de más, pero sí cosas que dicen algo que no es cierto, o que un usuario nuevo encontraría en su primer día:

- **Un valor viejo como actual.** El ADR 0021 dejó de enviar en las muestras los valores que un proveedor ya no da (una GPU dormida). La instantánea (`GetSnapshot`) seguía devolviendo el último valor leído alguna vez: al abrir la página de Gráficos con la GPU dormida, la app mostraba como actuales la temperatura y el consumo de antes de dormirse.
- **Un consumo imposible.** En el equipo de referencia el contador de energía de todo el equipo (`psys`) casi no avanza: la app mostraba «Consumo total del equipo: 0.1 W» junto a un procesador que gastaba 30 W.
- **Daemon ausente.** Si el daemon se detenía con la app abierta y no volvía, la página se quedaba congelada bajo «Se actualiza cada…». El aviso de la app mandaba a ejecutar un script del repositorio, que un usuario del paquete no tiene. La extensión instalada sola (desde extensions.gnome.org) decía «no responde», sin decir que falta instalar algo.
- **Línea de comandos.** `hwpulse-app --help` y `--version` abrían la ventana; `hwpulse list | head` terminaba con «Error: Broken pipe»; la salida redirigida a un archivo llevaba códigos de color; un texto largo desalineaba las columnas de `hwpulse get`.
- **Retoques de la interfaz:**
  - las escalas de las gráficas de memoria repetían el mismo número («9.7 / 9.7 / 9.7 GiB»);
  - el subtítulo decía «Se actualiza cada 0.5 s» en páginas cuyos datos llegan cada 2 s (Sensores);
  - conectar una memoria USB reconstruía la página visible aunque no tuviera que ver con ella;
  - la página de Energía tenía un hueco y dos secciones llamadas «Detalles»;
  - en una ventana angosta, volver a la lista y elegir la misma página no hacía nada;
  - un nombre con «&» (unos audífonos Bluetooth) dejaba su fila en blanco;
  - «Acerca de» no decía quién desarrolla HwPulse ni dónde reportar errores;
  - las duraciones largas salían en horas y minutos («16685 h 0 min»);
  - el español escribía los decimales con coma en dos textos y con punto en todos los valores.

## Decisión

**Una instantánea solo trae valores actuales.** `GetSnapshot` aplica la misma regla que las muestras: un valor que la última lectura de su proveedor no dio no se devuelve. Los clientes ya muestran «—» cuando falta un valor. El último valor sigue guardado para las alertas y el historial.

**Un consumo que no puede ser cierto no se muestra.** Si `psys` da menos que el consumo del procesador, esa lectura se descarta: la tarjeta no aparece. Sin el consumo del procesador para comparar, se muestra tal cual.

**Una carga que UPower no conoce no es un valor.** Hay periféricos que no dicen cuánta batería les queda (el G304, con pilas AA, solo informa «desconocido»). UPower rellena entonces el porcentaje con 50 % y lo marca para ignorarlo (`BatteryLevel` desconocido); HwPulse lo mostraba como una lectura. Ahora esa métrica no tiene valor: los clientes muestran «—» y la alerta de batería baja no la mira. Los periféricos que sí dan su porcentaje (MX Master 4, MX Keys Mini) no cambian.

**La carga de una batería es una fila con barra, no una gráfica.** Las gráficas de la app cubren los últimos 2 minutos, y en ese tiempo la carga de una batería no se mueve: siempre era una línea plana que ocupaba una tarjeta entera. Ahora la carga de la batería del equipo y la de cada periférico se muestran como en la configuración de energía del escritorio: nombre, barra y porcentaje. Los periféricos tienen su propia lista, «Baterías», aparte de sus ajustes. El consumo desde la batería sigue siendo una gráfica, porque sí cambia. Ver la descarga a lo largo de horas pediría guardar un historial largo, que el daemon no tiene ([ADR 0004](0004-performance-rules.md): sin escrituras al SSD).

**Procesador: una ficha por hilo, y las temperaturas de los núcleos avisan.**

- El uso y la frecuencia de cada hilo estaban en dos rejillas: 24 fichas para 12 hilos, y había que buscar el mismo hilo dos veces. Ahora hay una sola rejilla, «Hilos», con una ficha por hilo: el uso con su barra y, debajo, la frecuencia, siempre en GHz («0.80 GHz») para que se compare de un vistazo.
- Las barras de las fichas son más gruesas.
- La temperatura de cada núcleo se pone en ámbar 10 °C antes del umbral de la alerta de temperatura del procesador y en rojo al alcanzarlo, el número y la barra, igual que la barra superior ([ADR 0014](0014-ui-coherence.md)). Con la regla desactivada no hay color, y un cambio de umbral se aplica al momento. Esto matiza el [ADR 0021](0021-correct-behaviour.md), que dejó los colores solo en lo que una alerta vigila: la alerta vigila la temperatura del paquete, que nunca está por debajo de la de su núcleo más caliente, así que un núcleo en rojo no contradice a la notificación. La barra superior no cambia.
- El consumo de los núcleos pasa de gráfica a la lista de detalles: su curva era casi la misma que la del consumo del procesador.
- Cuatro gráficas se acomodan en dos filas de dos, no en tres y una sola.
- Agrupar las fichas por núcleo físico (cada núcleo con su temperatura y sus hilos) queda para después: el daemon no informa hoy qué hilo es de qué núcleo, y añadirlo cambia el contrato D-Bus.

**Un encabezado de sección solo aparece cuando hay varias secciones con algo que mostrar.** Antes bastaba con que existieran: «Batería» quedaba sobre la única gráfica de la página. Una interfaz de red desconectada sigue ocultando las suyas.

**Daemon ausente:**

- La app sabe cuándo el daemon deja el bus. Si a los 4 segundos no ha vuelto (un reinicio o una actualización tardan menos), cambia la página por el aviso con «Reintentar». Si vuelve después, la página regresa sola.
- El aviso nombra el paquete (`hwpulse-daemon`) y cómo ver el servicio (`systemctl --user status hwpulsed`).
- Abrir las preferencias sin daemon lo dice con un aviso breve en vez de no hacer nada.
- La extensión distingue «no está instalado» (el bus no conoce el servicio) de «no responde», y su descripción dice de dónde se instala el daemon. Con el aviso en la barra, cambiar un ajuste ya no dibuja etiquetas vacías junto a él.

**Línea de comandos:**

- La app declara sus opciones (`--page`, `--version`), así que `--help` las muestra y una opción mal escrita es un error.
- En el CLI, un tubo que se cierra no es un error; los colores y el borrado de pantalla de `watch` solo se usan en una terminal (y nunca con `NO_COLOR`); las columnas de `get` y `watch` se ensanchan con el texto más largo; la lista de `--help` lleva resúmenes de una línea.

**Interfaz:**

- Las escalas de memoria suben al menos en décimas de su unidad, con una sola unidad para los tres números.
- El subtítulo muestra el intervalo real de la página: el de las preferencias o, si es mayor, el mínimo de sus datos.
- Un cambio de dispositivos que no toca ni la lista de páginas ni la página visible no la reconstruye.
- Energía: la gráfica del consumo del equipo va bajo «Equipo», los detalles se llaman «Batería» y «Cargadores», y cada cargador es «Cargador (ADP1): Conectado».
- Los títulos de las filas que vienen del hardware se muestran como texto, no como marcado; los valores largos se recortan con puntos suspensivos.
- Atajos: Ctrl+W y Ctrl+Q cierran la app.
- «Acerca de» nombra al desarrollador y enlaza el repositorio y sus reportes.
- Las duraciones de dos días o más se muestran en días y horas («695 d 5 h»), igual en la app, el CLI y la extensión.
- El español de México usa punto decimal en todos los textos.
- La nota de la alerta de temperatura de la GPU ya no nombra a NVIDIA: vale para cualquier GPU.
- La sección «Configurar periféricos» dice que un dispositivo apagado o en reposo aparece ahí cuando despierta: sus ajustes solo se leen mientras responde ([ADR 0011](0011-peripheral-settings.md)), y sin esa frase parecía que un mouse con receptor USB no se podía configurar.
- Los encabezados de la tabla de procesos de la GPU son pequeños y atenuados, como los de la barra lateral.
- En la extensión: las etiquetas cortas «Fan», «Temp» y «Bat» se traducen; la pestaña de preferencias usa un icono que todos los temas tienen; el menú usa la orientación del diseño en vez de una propiedad obsoleta en GNOME 50.

**HwPulse tiene icono propio.** La app usaba el icono genérico de monitor del sistema del tema, que cambia de un escritorio a otro y no la distingue. El icono nuevo es un chip con la línea de pulso del icono simbólico de la extensión (`packaging/icons/`, a color y simbólico, con el identificador de la app como nombre). Lo usan el lanzador, la ventana, «Acerca de» y las notificaciones. Se instala con el paquete del daemon, que todos los demás necesitan: así una notificación lo muestra aunque la app no esté instalada.

**Textos en inglés.** Se releyeron todos y se cambiaron los que sonaban traducidos: «Life used», «Available spare», «Full-charge capacity», «Remaining energy», «AC power», «on the device», «canceled», entre otros. Las traducciones al español no cambian.

**El zip de la extensión no lleva el esquema compilado.** GNOME Shell lo compila al instalar, y extensions.gnome.org rechaza uno ya compilado. El paquete `.deb` no cambia: instala el XML en el sistema.

## Consecuencias

- Con la GPU dormida, la página de Gráficos muestra su historial y «—» en vez de valores de antes.
- En equipos cuyo `psys` no funciona, la app no muestra el consumo total del equipo. En los que sí funciona nada cambia.
- Quien instale solo la extensión sabe qué le falta.
- La salida del CLI se puede pasar a `head`, `grep` o un archivo sin limpiar nada.
- Lo que la revisión vio y se dejó como está:
  - un periférico que solo informa niveles (el G304: «baja», «normal»…) se muestra con el porcentaje aproximado que UPower asigna a cada nivel (10 % para «baja»), igual que la barra de la configuración del escritorio; la cifra aparenta más precisión de la que hay;
  - la salud de la batería puede pasar de 100 % (105.2 % en el equipo de referencia) porque la capacidad real medida supera la de diseño; es el dato que da el firmware;
  - `hwpulse --help` sigue solo en inglés ([ADR 0029](0029-translations.md));
  - la app sigue sin metadatos AppStream ([plan](../PLAN.md));
  - el texto del modo batería habla de «la laptop» también en un equipo de escritorio, donde ese ajuste no tiene efecto;
  - las preferencias de la extensión no impiden elegir tantas métricas de un componente que la barra se llene; la barra oculta grupos enteros, no valores sueltos ([ADR 0017](0017-panel-that-fits.md)).
- No se pudo probar en pantalla, solo con pruebas y leyendo el código: la GPU dormida (el equipo de referencia la tiene siempre activa) y la extensión sin el daemon instalado (el equipo lo tiene).

## Alternativas descartadas

- **Borrar el último valor de una métrica que deja de darse:** las alertas y el historial lo necesitan; basta con no presentarlo como actual.
- **Mostrar `psys` siempre:** un número que no puede ser cierto hace dudar de los demás.
- **Avisar de inmediato cuando el daemon deja el bus:** cada actualización del paquete haría parpadear el aviso.
- **Limitar la salud de la batería a 100 %:** ocultaría un dato real del firmware.
