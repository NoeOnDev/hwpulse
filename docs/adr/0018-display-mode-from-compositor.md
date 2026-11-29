# 0018 — La resolución en uso se pregunta al compositor

**Estado:** Aceptada · 2026-11-28

## Contexto

La página Pantallas mostraba, como «resolución nativa», el primer modo detallado del EDID que el kernel publica en `/sys/class/drm/<conector>/edid`. En el equipo de referencia, con un Odyssey G91F por HDMI, decía 3840×1080 a 120 Hz mientras la pantalla funcionaba a 5120×1440 a 143,98 Hz.

- Ese modo es el **preferido** del EDID, no el mejor del panel. En este monitor es un modo de compatibilidad.
- El modo en uso no está en lo que el kernel deja leer. Con el driver de NVIDIA en X11 el EDID de sysfs llega recortado a sus dos primeros bloques (256 bytes), aunque el propio EDID declara tres extensiones, y `modes` solo lista los modos que esos bloques describen: ninguno de 5120×1440.
- En X11 el kernel tampoco conoce el modo activo: lo fija el servidor gráfico.

## Decisión

**El daemon pregunta el modo en uso a Mutter**, el compositor de GNOME (`org.gnome.Mutter.DisplayConfig.GetCurrentState`, en el bus de sesión), que es quien lo fija. Cada monitor gana la fila «resolución en uso», y la del EDID pasa a llamarse **«modo preferido»**, que es lo que es. Si coincide con el modo en uso no se repite. Un monitor conectado que el compositor tiene apagado dice «Desactivada». La frecuencia lleva decimales cuando los tiene (143.98 Hz), como en Configuración.

**Por eventos.** Se pregunta una vez, y otra cuando Mutter emite `MonitorsChanged` o aparece en el bus. La llamada lleva `NO_AUTO_START`: nunca arranca nada. Sin Mutter (otro escritorio, una sesión sin gráficos) solo queda la fila del EDID, como antes.

**Emparejar las dos listas.** El kernel y Mutter no siempre nombran igual los conectores: en Wayland coinciden (`HDMI-A-1`), en X11 no (`HDMI-0` en NVIDIA, `eDP-1-1` con PRIME). Un conector y un monitor se emparejan, por este orden, por el mismo nombre, por el fabricante y el modelo del EDID, por ser la pantalla integrada, o por el mismo tipo de conector (HDMI, DP…). Fuera del nombre igual, solo cuando son el único candidato en los dos lados y sus fabricantes no se contradicen. Ante la duda (dos monitores idénticos con nombres que no coinciden) el conector se queda sin fila: es mejor no dar el dato que dar el de otro monitor.

## Consecuencias

- En el equipo de referencia: «Odyssey G91F: resolución en uso 5120×1440 a 143.98 Hz», «modo preferido 3840×1080 a 119.97 Hz»; la pantalla de la laptop, apagada en esa sesión, «Desactivada».
- Una fuente más por D-Bus y una segunda conexión al bus de sesión (la primera es la del propio daemon, que el crate de proveedores no conoce). Sin lecturas periódicas.
- El proveedor de pantallas espera la primera respuesta de Mutter antes de darse por listo, dentro del margen de arranque que ya tenían los proveedores asíncronos.
- Solo GNOME. KDE y los demás siguen con el modo preferido del EDID; agregar su compositor sería otro módulo junto a `mutter.rs`.
- La opción `upower` de `DiscoveryOptions` pasa a significar «usar los servicios D-Bus del escritorio» (ya cubría UDisks2, BlueZ, fwupd y PipeWire); con `--sysroot` no se pregunta al compositor.
- `scripts/nested-shell.sh` no muestra la fila nueva: su Mutter anidado presenta un monitor inventado como pantalla integrada (`LVDS1`, de «MetaProducts Inc.»), que se descarta porque su fabricante no es el del panel real.

## Alternativas descartadas

- **Leer más bloques del EDID:** el kernel no los entrega con este driver, y aun completos darían los modos posibles, no el que se usa.
- **`xrandr` o `nvidia-settings`:** lanzar procesos para leer datos va contra el [ADR 0004](0004-performance-rules.md), y no sirven en Wayland.
- **RandR directo desde el daemon:** ataría el daemon a X11 y a una pantalla; Mutter responde igual en X11 y en Wayland.
- **Solo cambiar el rótulo a «modo preferido»:** deja de mentir, pero no dice a qué resolución está la pantalla.
- **Emparejar por orden, por descarte o sin mirar el fabricante:** el monitor inventado de un compositor anidado acaba asignado a un monitor real. Pasó en la primera prueba: la pantalla de la laptop salía a 1280×800.
