# 0010 — Periféricos Logitech tras receptores USB

**Estado:** Aceptada · 2026-11-27 · Amplía la lectura HID++ de la Fase 6

## Contexto

En la Fase 6 se leían por HID++ los periféricos Logitech conectados **por Bluetooth**. Los ratones y teclados con receptor USB (Unifying, Bolt, Lightspeed) quedaban fuera. En el equipo de referencia se conectó un **G304** con receptor Lightspeed (`046d:c53f`).

En Linux, el driver `logitech-djreceiver` crea un dispositivo HID propio (driver `logitech-hidpp-device`) para cada periférico emparejado con el receptor, con su propio nodo `hidraw`. Las peticiones HID++ escritas en ese nodo las reenvía el kernel al receptor, sustituyendo el índice de dispositivo por la posición del periférico en el receptor, y las respuestas vuelven con esa posición (`0x01`), no con `0xFF`.

## Decisión

- **Usar el nodo de cada periférico**, no el del receptor. Así no hace falta implementar el protocolo HID++ 1.0 de los receptores, y el código de lectura es el mismo para Bluetooth y para USB.
- **No comparar el índice de dispositivo de las respuestas.** Cada nodo es de un solo periférico, así que las respuestas se reconocen por función, característica e id de software, que es suficiente.
- **Qué nodos se leen:** los de Logitech (`046D`) por Bluetooth, sea cual sea el driver (el MX Keys Mini usa `hid-vivaldi`), y los que tienen el driver `logitech-hidpp-device`, que son los que van tras un receptor. Los nodos de los propios receptores (`logitech-djreceiver`) se excluyen.
- **La regla udev** (`60-hwpulse-logitech.rules`) da acceso a esos mismos nodos al usuario de la sesión activa (`uaccess`): `KERNELS=="0005:046D:*"` o `DRIVERS=="logitech-hidpp-device"`.
- **Datos nuevos:**
  - Tipo de conexión: "Bluetooth" o "Receptor Lightspeed/Unifying/Bolt/Nano (USB)", según el id de producto del receptor.
  - Tasa de sondeo (`0x8060`, en Hz).
  - Estado de los perfiles internos (`0x8100`): si están activos, el ratón usa la sensibilidad y la tasa guardadas en su memoria.
- **Mismas reglas de consumo que en la Fase 6:** cada periférico se lee una vez al conectarse y, si está dormido, se reintenta a los 1, 5 y 15 minutos; nunca se lee de forma periódica.

## Consecuencias

- En el equipo de referencia se leen los tres periféricos: el MX Master 4 y el MX Keys Mini por Bluetooth, y el G304 por el receptor (firmware RQM 68.02.B0021, 3200 DPI, 1000 Hz, perfiles internos activos con el perfil 1). La batería del G304 ya la daba UPower.
- La información del receptor en sí (firmware, número de emparejamientos) no se muestra: necesitaría HID++ 1.0 y no aporta mucho.
- Al reinstalar el paquete se recarga la regla udev nueva y se vuelven a aplicar los permisos a los nodos `hidraw`.
- Al probarlo instalado apareció un fallo de la Fase 5: la unidad `hwpulsed.service` tenía `RestrictAddressFamilies=AF_UNIX`, que impide abrir el socket netlink del monitor de udev. Instalado, HwPulse no veía los dispositivos conectados después de arrancar. La unidad permite ahora `AF_UNIX AF_NETLINK`.

## Alternativas descartadas

- **Hablar con el receptor (HID++ 1.0) y direccionar cada posición:** más código y más protocolo para obtener lo mismo que da el nodo de cada periférico.
- **Dar acceso a todos los `hidraw` de Logitech, como hace solaar:** incluiría los receptores y otros dispositivos (por ejemplo, una webcam con HID) sin necesitarlo.
