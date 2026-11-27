# 0014 — Coherencia de la interfaz: colores de aviso, gráficas lentas y procesos

**Estado:** Aceptada · 2026-11-27 · Cambia el [ADR 0012](0012-processes.md) (CPU por proceso)

## Contexto

Una revisión de la app y de la extensión de punta a punta encontró datos que se contradecían o se leían mal:

- La barra coloreaba las temperaturas con sus propios umbrales (80 y 90 °C), mientras que las alertas del daemon avisan a 95 °C (CPU), 87 °C (GPU) y 70 °C (SSD). Un valor podía estar en rojo sin alerta, o haber alerta sin color. Además, el amarillo del aviso no se leía sobre un panel claro como el de Zorin.
- Las gráficas partían la línea si pasaban más de 5 s entre muestras. Los datos lentos (SMART, cada 10 s) y los que llegan por eventos (batería) quedaban como trozos sueltos o vacíos.
- Las páginas con datos que no cambian (Sistema, Dispositivos) decían "Se actualiza cada 0,5 s" y ofrecían exportar un historial que no tienen. Las tarjetas de sensores que nunca informan salían vacías.
- La lista de procesos daba la CPU en porcentaje de un núcleo, como `top` (`154,9 %`), y los nombres cortados a los 15 caracteres del kernel (`frigate.detecto`).

## Decisión

- **Un solo juego de umbrales.** La extensión lee las reglas de alerta del daemon (`ListAlertRules`, y otra vez con `AlertsChanged`). Una temperatura se pone en ámbar 10 °C antes de su alerta y en rojo al alcanzarla. La batería de un periférico se pone en ámbar al bajar de la suya. Una regla desactivada no colorea. Se quitan las claves `temp-warning` y `temp-critical` de la extensión; los umbrales se cambian en un solo sitio, las preferencias de la app.
- **Avisos con fondo, no con color de texto:** una píldora ámbar o roja, que se lee en paneles claros y oscuros.
- **Gráficas escalonadas para datos lentos.** Las métricas de los niveles `slow` y `event` mantienen su valor hasta el siguiente y llegan hasta el momento actual, sin huecos. Las rápidas siguen dejando un hueco donde nadie las leyó, porque ahí no hay dato.
- **Solo lo que existe:** una tarjeta aparece cuando su métrica tiene un valor o historial. Las páginas sin gráficas ni mosaicos no muestran la frecuencia de actualización ni el botón de exportar.
- **Procesos:** la CPU es la parte del procesador entero (0–100 %), como en el Monitor del sistema de GNOME, dividiendo por las CPU en línea de `/proc/stat`. Cuando el nombre tiene 15 caracteres, se completa con la primera palabra de `/proc/<pid>/cmdline` si empieza igual, y se guarda mientras viva el proceso.

## Consecuencias

- La barra, el menú y las notificaciones ya no se contradicen. Probado en un GNOME Shell anidado bajando las alertas: 76 °C en ámbar y 78 °C en rojo con la alerta del CPU a 78 °C, y 70 °C en rojo con la del SSD a 70 °C.
- Completar nombres solo lee `cmdline` de los procesos con el nombre cortado, una vez por proceso; el coste del escaneo no cambia de forma medible.
- `ProcessInfo.cpu` en D-Bus cambia de significado (de un núcleo al total). Los clientes son los de este repositorio y se actualizan a la vez.

## Alternativas descartadas

- **Mantener umbrales propios en la extensión:** es lo que causaba las contradicciones.
- **Unir los puntos de los datos lentos con líneas rectas:** dibujaría valores intermedios que nunca existieron. El valor de un sensor lento es el mismo hasta la siguiente lectura.
- **Leer `/proc/<pid>/exe` para el nombre:** solo se puede leer en los procesos propios, y para un intérprete da `python3`.
