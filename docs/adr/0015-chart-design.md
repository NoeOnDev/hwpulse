# 0015 — Diseño de las gráficas de la app

**Estado:** Aceptada · 2026-11-28 · Complementa el [ADR 0014](0014-ui-coherence.md) (gráficas escalonadas)

## Contexto

Las gráficas de la app se leían mal:

- El tope de la escala y "hace 2 min" iban superpuestos dentro del área de dibujo, y la línea los atravesaba.
- No había más eje que ese tope: sin pasar el cursor no se podía leer un valor, ni saber dónde estaban el cero o el momento actual.
- La línea usaba el color del texto, a 1,5 px, así que los datos no destacaban sobre el resto de la tarjeta.
- Un tramo sin historial (nadie leía la métrica) quedaba como un hueco que parecía un fallo.
- Las escalas automáticas terminaban en números como "4171 RPM", o mezclaban unidades ("0 MHz" bajo "4.00 GHz").
- La batería al 100 % se dibujaba como un rectángulo: una proporción contra un límite, no una tendencia.

## Decisión

- **El texto no comparte espacio con los datos.** La escala tiene su columna a la derecha, con tres números (base, mitad y tope) alineados con las líneas guía, y el tiempo su fila debajo ("hace 2 min", "hace 1 min", "ahora"). El valor bajo el puntero va en el encabezado de la tarjeta.
- **Los datos llevan el color de acento del sistema; el texto, los colores de texto.** Línea de 2 px, área muy tenue debajo y un punto con anillo en el valor actual. La segunda serie de una gráfica (la subida) va discontinua: nunca se distingue solo por el color.
- **Escalas con números limpios.** Los porcentajes van siempre de 0 a 100. Tasas, potencia, velocidades de ventilador y frecuencias parten de cero, donde el área rellena es honesta. Temperaturas y cantidades de memoria se ajustan a los datos, cuyos cambios no se verían de otro modo. Pasos de 1, 2, 2,5 y 5 por potencias de diez, y múltiplos binarios para bytes; una sola unidad por escala.
- **Un hueco se rotula.** Entre dos tramos de una métrica rápida se dibuja una banda con "sin lectura" (si cabe), y el puntero dice lo mismo. El tramo anterior a la primera muestra queda vacío.
- **Un nivel que apenas cambia es un medidor.** En el Resumen, la batería del equipo y las de los periféricos se muestran con una barra de 0 a 100 %, alineadas para compararlas. La página Energía conserva la gráfica escalonada de la batería.

## Consecuencias

- El área de datos sube de 72 a 84 px, más los márgenes de los ejes: cada tarjeta con gráfica es unos 40 px más alta.
- El coste de dibujo no cambia de forma apreciable: mismas muestras y un redibujado por muestra. La escala se calcula sin reservar memoria.
- El texto "sin lectura" se dibuja con la API de texto simple de Cairo, con la familia de la fuente de la interfaz. Evita agregar `pangocairo` como dependencia a cambio de un texto sin el ajuste fino de Pango.
- La pista "Abrir su página" de las tarjetas del Resumen pasa al encabezado: sobre la gráfica tapaba el dato que el puntero estaba leyendo.
- De paso, los manejadores del puntero dejan de retener la gráfica (antes cada página reconstruida dejaba vivos sus widgets).

## Alternativas descartadas

- **Un color por componente:** más vistoso, pero el color pasa a significar "qué tarjeta es", que ya dicen el título y el icono, y compite con el ámbar y el rojo de los avisos.
- **Suavizar la línea:** dibujaría valores que no se midieron. Si una serie resulta demasiado ruidosa, se promediará a 1 s solo para el dibujo.
- **Partir todas las escalas de cero:** una temperatura entre 55 y 65 °C o una memoria usada casi constante quedarían como una línea plana.
- **Colorear la línea al cruzar el umbral de alerta:** la app todavía no lee las reglas de alerta para sus páginas; queda para cuando lo haga, con los mismos umbrales que la barra (ADR 0014).
