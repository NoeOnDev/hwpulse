# 0033 — De vuelta al núcleo: solo lo que se mira para saber cómo va el equipo

**Estado:** Aceptada · 2026-12-17 · Reemplaza los ADR [0010](0010-logitech-receivers.md), [0011](0011-peripheral-settings.md) y [0018](0018-display-mode-from-compositor.md); matiza los ADR [0003](0003-privilege-model.md) (módulos de memoria), [0006](0006-alerts.md) (regla de batería de periféricos), [0008](0008-preferences-and-self-test.md) (autoprueba), [0026](0026-hotplugged-devices.md) (qué se vigila en caliente) y [0028](0028-packages.md) (regla udev del paquete del daemon)

## Contexto

HwPulse nació para ver, de un vistazo y sin gastar recursos, cómo va el equipo: uso, temperatura y consumo del procesador, la memoria, la gráfica y el SSD. Con las fases fue sumando inventarios y ajustes que no responden esa pregunta: pantallas, dispositivos USB y PCI, audio, red, firmware, datos del sistema, los módulos de memoria, las baterías de los periféricos y los ajustes de los mouses y teclados Logitech.

En el equipo de referencia eso eran 134 de los 238 valores que ofrecía el daemon, y cerca de 5,200 de las 12,800 líneas que leen el hardware. Medido con el daemon de la versión 0.1.0 tras 7.4 días encendido:

- 10.5 MB de memoria y 2 min 37 s de procesador en total (0.025 % de un núcleo);
- los proveedores de pantallas, dispositivos, audio, Bluetooth y Logitech se habían leído una vez cada uno, y el de red, 18.

Es decir: lo que nadie mira ya no costaba nada al ejecutarse, por la regla de leer solo lo suscrito ([ADR 0004](0004-performance-rules.md)). Lo que costaba era otra cosa:

- **Una interfaz llena.** Doce páginas en la app, y una lista larga donde elegir en las preferencias de la extensión, para usar seis.
- **Un permiso delicado.** Para hablar con los dispositivos Logitech, el paquete del daemon instalaba una regla udev que daba a la sesión acceso a sus nodos `hidraw`, por donde también pasa lo que se teclea ([ADR 0010](0010-logitech-receivers.md)).
- **Dependencias.** El audio pedía PipeWire para ejecutar, y `libclang` para compilar.
- **Código que mantener** para funciones que quien hizo HwPulse no usa.

## Decisión

**HwPulse lee lo que dice cómo va el equipo, y nada más:**

| Se queda | Se va |
|---|---|
| Procesador: uso, frecuencia, temperatura, consumo, carga; por hilo y por núcleo | Periféricos: baterías (UPower y HID++) y ajustes Logitech |
| Memoria: RAM y swap | Módulos de memoria (DMI, desde el servicio con privilegios) |
| Gráficos: Intel, NVIDIA y AMD; procesos de la GPU NVIDIA | Bluetooth |
| Almacenamiento: actividad, temperatura y salud SMART | Pantallas (conectores y el modo que da el compositor) |
| Sensores de la placa y ventiladores | Dispositivos USB y PCI |
| Batería de la laptop y cargadores | Audio |
| Alertas de calor y del SSD; modo de ahorro con batería | Red |
| Exportar el historial | Sistema y firmware |

Y con ello:

- **Sin acciones sobre el hardware.** Se van los ajustes de los periféricos y el botón de la autoprueba SMART. El resultado de la última autoprueba se sigue mostrando: lo da UDisks2 junto con la salud. HwPulse vuelve a ser de solo lectura; lo único que cambia son sus propios ajustes (alertas, modo de ahorro).
- **Sin regla udev.** El paquete del daemon ya no instala `60-hwpulse-logitech.rules`. Al actualizar desde una versión anterior a la 0.2.0, su script de instalación recarga las reglas y vuelve a evaluar los nodos `hidraw`, para quitar el acceso a los dispositivos ya conectados sin esperar a que se reconecten.
- **Las baterías de los periféricos no se siguen.** Siguen estando en UPower, que es de donde sale la batería de la laptop: el proveedor las lee una vez al enumerar, ve que no son suyas y no se suscribe a sus cambios. Que un mouse informe de su carga ya no despierta al daemon.
- **La vigilancia en caliente se reduce** a lo que queda: discos, sensores, tarjetas gráficas y dispositivos PCI. Conectar un dispositivo USB o cambiar de red ya no despierta al daemon ([ADR 0026](0026-hotplugged-devices.md)).
- **El contrato D-Bus pierde métodos:** `StartSelfTest`, `ListPeripheralSettings` y `SetPeripheralSetting` en el daemon; `GetMemory` en el servicio con privilegios, cuyo `GetCapabilities` ya no cuenta módulos. Los nombres de las interfaces no cambian (`Daemon1`, `Privileged1`): los clientes en Rust se publican y se instalan con la misma versión que el daemon ([ADR 0028](0028-packages.md)), y la extensión nunca usó esos métodos.
- **Categorías y unidades:** quedan siete categorías (procesador, memoria, gráficos, almacenamiento, sensores, energía y HwPulse) y se van las unidades que solo usaba lo quitado (MT/s, Mb/s, dBm).
- **La gráfica de la app dibuja una sola serie.** La segunda solo existía para la subida junto a la descarga.
- **El servicio con privilegios** conserva sus dos capacidades: `CAP_DAC_READ_SEARCH` sigue haciendo falta para RAPL y `CAP_PERFMON` para la GPU Intel.

Es la versión **0.2.0**: quita funciones.

## Consecuencias

- La app tiene seis páginas de hardware además del Resumen y la de HwPulse; el menú de la barra, una fila por componente sin la de periféricos.
- Unos 104 valores en el equipo de referencia, en vez de 238.
- El paquete del daemon ya no depende de PipeWire; compilar ya no pide `libpipewire-0.3-dev`, `libspa-0.2-dev` ni `libclang`.
- Desaparece del README la advertencia sobre el acceso a los nodos `hidraw`.
- **No es más ligero al ejecutarse de forma apreciable:** ya lo era. Se gana en lo que se ve, en permisos y en mantenimiento.
- **Quien usaba lo quitado lo pierde al actualizar.** Para las baterías de los periféricos está la configuración de energía de GNOME; para los ajustes Logitech, Solaar. La versión 0.1.1 sigue en la página de versiones y en la etiqueta `v0.1.1`.
- La extensión 0.1.1 con un daemon 0.2.0 funciona: no encuentra valores de periféricos y no muestra su fila. La extensión 0.2.0 con un daemon anterior muestra los valores de red o periféricos que alguien tuviera elegidos con el icono de HwPulse.
- Las capturas de `fixtures/` pierden lo que ningún proveedor lee ya (red, USB, DMI, pantallas), y `scripts/capture-fixtures.sh` deja de capturarlo.
- El video de demostración y las capturas del README mostraban páginas que ya no existen: las capturas se rehacen; el video queda fuera del README hasta volver a grabarlo.

## Alternativas descartadas

- **Ocultar las páginas y dejar el código:** la interfaz quedaría igual de limpia, pero seguirían la regla udev, PipeWire y todo lo que mantener.
- **Opciones de compilación (`features`) por grupo:** cada combinación sería un programa distinto que probar, para un proyecto con un solo equipo de referencia.
- **Un complemento aparte para los periféricos:** es otro proyecto; Solaar ya existe.
- **Quitar también los procesos de la GPU:** responden la pregunta que sigue a «la GPU está al 80 %», y no piden permisos ni dependencias nuevas ([ADR 0024](0024-gpu-processes-only.md)).
- **Quitar el soporte de AMD**, que sigue sin probarse en hardware real ([ADR 0009](0009-second-vendor-amd.md)): no cuesta nada mientras no haya una GPU AMD, y es lo que hace útil a HwPulse en otros equipos.
