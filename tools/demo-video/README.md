# Video de demostración

Proyecto de [Remotion](https://www.remotion.dev) que monta el video de demostración de HwPulse a partir de tomas grabadas de la app, la extensión y el CLI. No forma parte de HwPulse ni de sus paquetes: solo sirve para generar el video del README.

Remotion es gratuito para personas y equipos de hasta tres; su licencia no es libre. Aquí solo se usa para generar el video.

## Qué hay

- `src/`: el montaje. `Demo.tsx` encadena las escenas; `Scenes.tsx` y `Alerts.tsx` dicen qué tramo de cada toma se usa, a qué velocidad y con qué rótulos; `Title.tsx` y `EndCard.tsx` son las tarjetas de inicio y cierre.
- `public/takes/`: las tomas (`.mp4`, 1280×720 a 30 cuadros por segundo). No están en git.
- `public/icon.svg`: copia del icono de la app (`packaging/icons/`).
- `out/`: lo que se genera. No está en git.
- `recording/`: los scripts con que se grabaron las tomas, tal como se usaron. Son una referencia: suponen la disposición de carpetas de la sesión en que se escribieron (`HWPULSE_STUDIO`) y las coordenadas de un monitor de 1280×720 con el tema de Zorin, así que hay que revisarlos antes de volver a usarlos.

## Generar el video

```bash
npm install
npx remotion render HwPulseDemo out/hwpulse-demo.mp4
```

Para ver y ajustar el montaje en el navegador:

```bash
npx remotion studio
```

## Cómo se grabaron las tomas

En una sesión de GNOME Shell sin ventana y aislada (su propio bus, su propia configuración y un monitor virtual), con el hardware real y los paquetes instalados, en inglés y con el tema oscuro. Un puntero y un teclado virtuales manejan esa sesión, así que no se toca el escritorio de quien graba. La imagen se toma con la grabación de pantalla de Mutter (`org.gnome.Mutter.ScreenCast`) y se codifica con GStreamer.

Cada toma es un guion (`recording/t*.js`) que mueve el puntero y hace clic mientras `rec.py` graba. Dos cosas que conviene saber antes de repetirlas:

- La notificación de una alerta sale cuando su regla lleva un minuto cumpliéndose, y el daemon no la repite en 10 minutos: se graba a la primera.
- El `ibus-daemon` de la sesión aislada llegó a ocupar 17 GiB en pocos minutos. `guard.sh` lo detiene y vigila la memoria de la sesión.

Lo que no sale a propósito, por ser datos de quien grabó: la sección Bluetooth y los equipos emparejados de la página Periféricos, la tabla de procesos de la GPU y las páginas Sistema, Audio y Dispositivos.
