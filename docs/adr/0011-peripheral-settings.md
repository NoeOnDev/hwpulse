# 0011 — Cambiar ajustes de los periféricos Logitech

**Estado:** Aceptada · 2026-11-27 · Sustituye la regla "solo lectura" de la Fase 6 para estos ajustes

## Contexto

Hasta la Fase 8a, HwPulse solo leía los periféricos Logitech: nunca enviaba una función "set". El usuario quiere cambiar desde la app la sensibilidad (DPI), la tasa de sondeo, la rueda (SmartShift y sentido del desplazamiento) y las teclas Fn. Escribir en un dispositivo es más delicado que leer: un valor fuera de rango o un bit equivocado puede dejarlo funcionando mal hasta que se corrija.

Antes de escribir código se probaron las escrituras en los tres dispositivos del equipo de referencia, siempre deshaciéndolas:

- **G304:** el DPI se acepta incluso con los perfiles internos activos. La tasa de sondeo se rechaza con el error 2 (argumento no válido) mientras los perfiles estén activos, y se acepta con ellos desactivados.
- **MX Master 4:** acepta el umbral de SmartShift y la inversión de la rueda.
- **MX Keys Mini:** acepta el cambio de las teclas Fn.

## Decisión

**Qué se puede cambiar**, solo lo que el dispositivo declara tener:

| Ajuste | Característica HID++ | Cómo se valida |
|---|---|---|
| Sensibilidad (DPI) | `0x2201` (función 3) | Rango y paso, o lista, que da el propio sensor (función 1) |
| Tasa de sondeo | `0x8060` (función 2) | Tasas que da el dispositivo (función 0); bloqueada con perfiles internos activos |
| Perfiles internos | `0x8100` (función 1) | Activos o desactivados |
| Modo, umbral y fuerza de SmartShift | `0x2111` (función 2) | Carraca o libre; 1–50; 1–100 %. Cada escritura cambia un solo campo (0 = no cambiar) |
| Invertir el desplazamiento | `0x2121` (función 2) | Solo el bit 2: los demás (resolución y envío por HID++) se conservan tal como se leen |
| F1–F12 sin presionar Fn | `0x40A3` (función 1) | Se escribe para el canal Easy-Switch en uso |

**No se ofrece cambiar la resolución de la rueda**, aunque el usuario la pidió dentro de "Rueda". El kernel (`hid-logitech-hidpp`) activa la alta resolución y escala el desplazamiento según ella. Si se cambia por debajo, el desplazamiento iría 8 veces más rápido o más lento.

**Cómo se escribe:**

1. La app (diálogo "Configurar…" en la página Periféricos) o la CLI (`hwpulse peripherals set`) llaman a `SetPeripheralSetting(dispositivo, ajuste, valor)`.
2. El daemon pasa la orden al hilo de Logitech, que es el único que abre los nodos `hidraw`. Lo despierta con un `eventfd`, así que las lecturas y las escrituras nunca se cruzan.
3. Ese hilo valida el valor contra lo leído, lo escribe, **lo vuelve a leer para confirmarlo** y relee todo el dispositivo para publicar los valores nuevos.
4. La llamada D-Bus solo termina bien si el dispositivo confirmó el cambio. Si no, devuelve el motivo: valor no válido, bloqueado, sin respuesta o no aplicado.

`ListPeripheralSettings()` da a los clientes cada ajuste con su tipo (número, opción o interruptor), sus límites y, si está bloqueado, el motivo.

**HwPulse no guarda ni vuelve a aplicar los ajustes.** Quedan en el dispositivo. Algunos, como el DPI de un mouse con perfiles internos o la tasa en modo equipo, pueden volver a su valor al apagar el mouse o cambiar de perfil. Reaplicarlos al reconectar significaría escribir en el dispositivo sin que el usuario lo pida.

## Consecuencias

- **Probado en el equipo de referencia desde la CLI y la app:**
  - DPI del G304 (3200 → 1600/3250 → 3200).
  - Rechazo de 1610 DPI por no ser múltiplo de 50.
  - Tasa bloqueada con perfiles activos y desbloqueada al desactivarlos (500 Hz → 1000 Hz).
  - Umbral de SmartShift del MX Master 4 (12 → 13 → 12).
  - Teclas Fn del MX Keys Mini.
  
  Todo quedó como estaba.
- La regla udev ya daba lectura y escritura sobre esos nodos (ADR 0010); no hacen falta más permisos.
- **Convivencia con solaar:** si solaar está en marcha (en el equipo de referencia se inicia con la sesión), al reconectarse un dispositivo vuelve a aplicar sus propios ajustes guardados y puede deshacer los cambios hechos desde HwPulse. Conviene usar uno de los dos para cambiar ajustes.

## Alternativas descartadas

- **Guardar los ajustes y reaplicarlos al conectar, como solaar:** escrituras automáticas, posible pelea con solaar y más complejidad. Queda abierto si se pide.
- **Escribir desde la app abriendo el `hidraw` directamente:** dos procesos hablando a la vez con el mismo dispositivo, y la app tendría que saber HID++.
- **Ofrecer la retroiluminación y la háptica:** el usuario no las eligió, y están menos documentadas.
