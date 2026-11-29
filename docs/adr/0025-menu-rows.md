# 0025 — Menú de la barra configurable

**Estado:** Aceptada · 2026-11-29 · Amplía el [ADR 0017](0017-panel-that-fits.md) (el menú en columnas)

## Contexto

El menú de la barra tiene una fila por componente: procesador, memoria, swap, cada GPU, cada disco, batería, ventiladores y periféricos. Cada fila lleva unos valores fijos. Las filas estaban en una tabla dentro de `format.js`, así que no se podía:

- quitar una fila que no interesa, como la iGPU o la swap;
- elegir los valores de un componente, por ejemplo la frecuencia y el consumo de la GPU en vez de su uso;
- cambiar el orden.

## Decisión

**Una clave nueva, `menu-rows`** (`a(sbas)`), guarda una lista de entradas `(fila, visible, valores)`.

- **Filas fijas:** `cpu`, `memory`, `swap` y `fans`. Sus valores son identificadores o patrones de métricas.
- **Una fila por dispositivo:** `gpu.<dispositivo>` y `disk.<dispositivo>`. Cada GPU y cada disco se configuran por separado (ocultar la iGPU sin ocultar la NVIDIA). Sus valores son lo que sigue al dispositivo en el identificador: `usage`, `temp`…
- **Una fila para todo un grupo:** `battery` y `peripheral`. Sus dispositivos van y vienen y suelen ser varios, así que se configuran juntos y se muestran una fila por dispositivo.

**Cómo se aplica la clave:**

- Vacía, que es su valor por defecto, da el mismo menú de antes.
- Las filas que la clave nombra van primero, en su orden. Las demás van detrás, con sus valores por defecto. Así aparece sola una GPU o un disco que llega después.
- Al guardar se conservan las filas de dispositivos que ahora no están, como un disco externo.
- Una fila nunca toma métricas de otra. Por ejemplo, un patrón en la del procesador no trae los hilos.
- Una fila sin valores no se muestra.

**Valores que ofrece cada fila:** los números y estados cortos que ofrece el equipo, igual que en el selector de la barra (`fitsPanel`). Los valores por defecto van primero.

- El estado de energía de una GPU no se ofrece, porque la fila ya dice «En reposo» por sí sola.
- Si el primer valor elegido es un porcentaje, el menú lo dibuja como una barra, como antes.

**Preferencias:** una página nueva, «Menú», junto a la de la barra, que pasa a llamarse «Barra».

- Cada fila es una fila desplegable con interruptor, que la muestra u oculta, y flechas para ordenarla.
- Desplegada, tiene un interruptor por valor.
- Debajo del nombre de cada fila se ven los valores que lleva.
- «Restablecer» borra la clave y vuelve al menú por defecto.
- Cambiar un valor no rehace la lista, así que la fila no se cierra.

**El menú** lee la clave cada vez que se abre. Si está abierto cuando cambia, se rehace.

**Las reglas viven en `format.js`** (`menuLayout`, `menuCandidates`, `chosenFields`, `toggleField`, `layoutValue`), sin GNOME Shell ni GTK. El menú y las preferencias las comparten, y las pruebas de Node las cubren.

## Consecuencias

- Quien no toca nada ve el mismo menú. Quien lo configura puede dejarlo en lo que mira de verdad.
- Más valores no cuestan nada con el menú cerrado: el menú solo lee mientras está abierto ([ADR 0020](0020-no-reads-nobody-needs.md)).
- Una GPU o un disco nuevos aparecen al final del menú, con sus valores por defecto, hasta que se ordenen.
- Las baterías y los periféricos se configuran juntos. No se puede ocultar un solo ratón.

## Alternativas descartadas

- **Una fila por tipo de GPU o de disco:** no dejaría ocultar la iGPU y dejar la NVIDIA, lo primero que se echa de menos con dos GPU.
- **Una fila por cada periférico:** aparecen y desaparecen al conectarse, y la lista de las preferencias cambiaría cada vez.
- **Una clave por fila,** o claves separadas para el orden, la visibilidad y los valores: una sola clave se guarda, se restablece y se lee de una vez.
- **Arrastrar para ordenar:** las flechas, como en la lista de la barra, se manejan también con el teclado.
