# 0017 — La barra que cabe, el menú en columnas y el selector de métricas

**Estado:** Aceptada · 2026-11-28 · Complementa el [ADR 0014](0014-ui-coherence.md) (colores de aviso de la barra)

## Contexto

Una revisión de la extensión en un GNOME Shell anidado, con el tema claro y el oscuro, encontró:

- Con muchas métricas la barra pedía más ancho del que el panel le da: los valores se cortaban a «2…» y los indicadores del sistema (red, volumen, batería) salían de la pantalla.
- En la posición «Izquierda» el indicador quedaba delante del botón de Actividades, y en «Centro», delante del reloj.
- El menú cambiaba de ancho cada segundo (12 px de vaivén en 14 s) porque el ancho de cada valor dependía de sus cifras, y los valores no formaban columnas.
- Si el daemon dejaba el bus, la barra mostraba el mismo icono que cuando no hay métricas elegidas.
- El diálogo «Agregar» listaba las 229 métricas del equipo, incluidas las de texto (TPM, modelos, versiones), se cerraba tras cada alta y dejaba el campo de patrón al final de la lista.
- El icono del disco era el `drive-harddisk-solidstate-symbolic` del tema, que en Zorin es un rectángulo relleno.

## Decisión

**La barra oculta lo que no cabe.** Antes de cada fotograma en que cambió un texto, la extensión compara el ancho de sus grupos con el que el panel da a su zona: cada lado recibe la mitad de lo que deja el centro, y el centro, lo que dejan los dos lados. Si no caben, oculta grupos enteros desde el final (nunca el primero) y pone «+N» con los valores ocultos; el menú lo dice con una línea. Un grupo vuelve cuando sobran 24 px, para que un valor que cambia de ancho no lo haga parpadear. Así los valores ya no se cortan a «2…».

**Posición.** A la derecha, el indicador va delante de los indicadores del sistema. A la izquierda y en el centro va detrás de lo que ya hay: Actividades y el reloj quedan primero en su zona.

**Sin daemon, un aviso; nadie lo arranca a escondidas.** Cuando el daemon deja el bus, los últimos valores siguen 8 s atenuados (systemd lo reinicia a los 5 s de un fallo, y una actualización, al momento). Después la barra muestra un icono de advertencia. Abrir el menú vuelve a pedir las métricas, que es lo que lo arranca por activación D-Bus. La extensión no reintenta sola: un daemon parado a mano con `systemctl --user stop` no debe volver por su cuenta.

**Menú en columnas.** El porcentaje de la barra de cada fila va junto a ella, en la misma columna para todas las filas. Los demás valores tienen un ancho por tipo (temperatura, vatios, cantidad, tasa, RPM), así se alinean de fila en fila y el menú conserva su ancho. La barra de una fila toma el color del aviso de su valor. El disco muestra su actividad como barra, igual que su tarjeta en el Resumen de la app. Las filas sin barra miden lo mismo que las demás, y sin la app instalada las filas solo informan.

**El selector ofrece lo que tiene sentido en una barra:** números con unidad y estados cortos (carga media, estado de la batería, de la GPU o de la red, cargador). Nombres, modelos, versiones y contadores quedan fuera, pero cualquier identificador o patrón se puede escribir en el campo que hay bajo la lista, siempre a la vista. Una fila agrega su métrica o la quita, y el diálogo sigue abierto. La búsqueda ignora mayúsculas y acentos.

**Icono de disco según lo que es:** una tarjeta M.2 propia (`hwpulse-ssd-symbolic`) para las unidades NVMe y el disco del tema (`drive-harddisk-symbolic`) para las demás, en la barra, el menú, el Resumen y la barra lateral de la app. Dos discos o dos interfaces de red ya no comparten etiqueta en la barra. Un periférico Bluetooth lleva el icono de lo que es (audífonos, teclado, control…), que la extensión toma del tipo que da BlueZ; antes todo lo que no se llamara teclado salía como mouse.

## Consecuencias

- El ajuste de la barra mide sus grupos solo cuando cambió algún texto y antes de pintar; no agrega temporizadores. Usa `Main.panel._leftBox`, `_centerBox` y `_rightBox`, que no son API pública de GNOME Shell: hay que revisarlo al subir de versión.
- En el centro, el indicador sigue desplazando el reloj, porque el panel centra esa zona entera; ahora lo desplaza hacia la izquierda en vez de quedar delante.
- El menú es más ancho que antes (la fila del disco, con dos tasas, marca el ancho), a cambio de no moverse.
- Las métricas de texto que alguien ya tuviera en la barra siguen funcionando; solo dejan de ofrecerse en la lista.
- No se muestra el valor actual de cada métrica en el selector: pedirlos todos haría leer al daemon cada proveedor, contra la regla de leer solo lo suscrito ([ADR 0004](0004-performance-rules.md)).
- El menú sigue sin fila de red, como el Resumen de la app, del que es reflejo; y el disco sigue usando ↓ y ↑ para lectura y escritura, igual que la app.

## Alternativas descartadas

- **Reintentar la conexión con un temporizador:** reviviría un daemon que el usuario paró a propósito. De los fallos ya se encarga systemd.
- **Limitar el número de métricas en las preferencias:** el límite depende del ancho de la pantalla y de lo que haya en la barra, que las preferencias (otro proceso) no conocen.
- **Dejar que el texto se encoja o se corte:** un «2…» no es un dato.
- **Una cuadrícula con una columna por magnitud en todo el menú:** las filas tienen magnitudes distintas (tasas, RPM, estados) y quedarían casi todas las celdas vacías.
- **Un icono de M.2 en diagonal:** se distingue más de la RAM, pero a 16 px sale borroso.
