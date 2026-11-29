# HwPulse

Monitor de hardware para Linux/GNOME: lo esencial en la barra superior y todo el detalle en una app de escritorio, en tiempo real y sin perjudicar al propio hardware.

> **Estado:** Fase 8 completada (alertas, modo batería, exportación del historial, preferencias, autoprueba SMART, soporte de AMD, ajustes de periféricos Logitech y procesos de la GPU). El daemon lee CPU (Intel y AMD), RAM, disco y salud del SSD, sensores, GPU Intel, NVIDIA y AMD, batería, periféricos y Bluetooth (incluidos los ajustes de mouses y teclados Logitech por HID++, por Bluetooth o con receptor Unifying, Bolt o Lightspeed), red, audio, pantallas, dispositivos USB y PCI, sistema y firmware; la extensión muestra lo esencial en la barra superior y la app de escritorio, todo con gráficas e historial. Un servicio de sistema opcional agrega los vatios del CPU, el uso de la iGPU por motor y los módulos de RAM, sin pedir contraseña.

## Instalar

Probado en Ubuntu 24.04 y Zorin OS 18 (GNOME 46). Hacen falta Rust (con `rustup`) y las librerías de desarrollo; la lista exacta está en [CONTRIBUTING.md](CONTRIBUTING.md#requisitos).

```bash
git clone https://github.com/NoeOnDev/hwpulse.git && cd hwpulse
```

```bash
scripts/build-deb.sh
```

```bash
sudo apt install ./target/debian/*.deb
```

Es la única vez que se pide la contraseña. Después, cierra la sesión y vuelve a entrar (en X11 basta Alt+F2, `r`, Enter) y activa la extensión si no lo estaba:

```bash
gnome-extensions enable hwpulse@noeondev.github.io
```

### Solo una parte

Cada componente tiene su paquete; todos necesitan `hwpulse-daemon`, que `apt` instala con ellos.

| Quiero | Paquetes |
|---|---|
| Todo | `hwpulse` |
| Solo el indicador de la barra | `gnome-shell-extension-hwpulse` |
| Solo la app | `hwpulse-app` |
| Solo la terminal | `hwpulse-cli` |
| Sin el servicio con privilegios | cualquiera de los anteriores con `--no-install-recommends` |

Por ejemplo, solo la terminal:

```bash
sudo apt install ./target/debian/hwpulse-daemon_*.deb ./target/debian/hwpulse-privd_*.deb ./target/debian/hwpulse-cli_*.deb
```

## La barra y su menú

La barra muestra el uso y la temperatura del procesador, el uso de la RAM y el uso y la temperatura de la GPU, cada componente con su icono; si la GPU dedicada está en reposo pone "reposo". Un valor se marca en ámbar cerca de su alerta y en rojo al alcanzarla. En las preferencias de la extensión se eligen las métricas (con buscador y vista previa) y si cada componente lleva un icono, una etiqueta corta (CPU, RAM, GPU) o nada. Si no caben todas, la barra oculta las últimas y pone «+N»; si el daemon no responde, muestra un aviso. Al hacer clic se abre un resumen con una fila por componente, con su icono y una barra de uso; al dar clic en una fila se abre la app en esa página. En la página «Menú» de las preferencias se elige qué filas aparecen, en qué orden y qué valores lleva cada una (por ejemplo, la temperatura y la frecuencia de la GPU NVIDIA, sin la iGPU); «Restablecer» vuelve al menú por defecto.

## Probarlo durante el desarrollo

Sin empaquetar, para tu usuario y sin el servicio con privilegios:

```bash
scripts/dev-install.sh
```

```bash
hwpulse watch
```

La primera vez hay que recargar GNOME Shell (Alt+F2, `r`, Enter en X11) y activar la extensión:

```bash
gnome-extensions enable hwpulse@noeondev.github.io
```

La app aparece en el menú de aplicaciones como **HwPulse**, y también se abre desde el menú de la barra. Su Resumen tiene una tarjeta por componente que lleva a su página; las gráficas muestran los últimos 2 minutos, con su escala a la derecha, y al pasar el cursor, el valor de cada momento; las baterías se ven como medidores.

`hwpulse list` muestra todas las métricas, `hwpulse get 'gpu.*'` lee las que coincidan y `hwpulse stats` enseña cuánto cuesta leer cada fuente. El daemon arranca solo la primera vez que un cliente lo necesita.

**Alertas.** El daemon avisa con una notificación del escritorio si el procesador, la GPU o el SSD se calientan demasiado durante un minuto, si el SSD informa de un problema o se acerca al final de su vida útil, si un periférico se queda con poca batería o si hubo un apagado inesperado. `hwpulse alerts` muestra las reglas y las alertas activas; `hwpulse alerts set cpu_temp --threshold 90` cambia un umbral y `hwpulse alerts set ssd_temp --off` desactiva una regla.

**Modo batería.** Con la laptop desconectada de la corriente o con el perfil «Ahorro de energía» de GNOME, HwPulse lee y envía los datos la mitad de veces: la barra se actualiza cada 2 s y la app cada 1 s. `hwpulse power` muestra el estado y `hwpulse power --saver off` lo desactiva.

**Exportar el historial.** El botón "Exportar historial" de cada página de la app guarda los últimos 10 minutos de sus métricas en CSV, o en JSON si el nombre termina en `.json`. Desde la terminal: `hwpulse export 'cpu.*' -o cpu.csv`. Solo hay historial de las métricas que algún cliente ha leído recientemente.

**Procesos de la GPU.** En la página Gráficos, bajo las gráficas de cada GPU NVIDIA, se ven los procesos que la usan, con su uso, su VRAM y el icono de su aplicación. Se actualizan cada 2 s solo mientras miras la página, y aparecen también los de root sin pedir contraseña. Una GPU en reposo no se consulta, así que no la despierta. Para la CPU, la memoria o el disco de cada proceso está el Monitor del sistema de GNOME.

**Ajustes de los periféricos Logitech.** En la página Periféricos, "Configurar…" abre los ajustes de cada mouse o teclado: sensibilidad (DPI), tasa de sondeo, perfiles internos, SmartShift, sentido del desplazamiento y teclas Fn, según lo que tenga cada uno. Desde la terminal: `hwpulse peripherals` y `hwpulse peripherals set <dispositivo> <ajuste> <valor>`. Si usas solaar a la vez, puede volver a aplicar sus propios ajustes al reconectarse el dispositivo.

**Acceso a los periféricos Logitech.** Para hablarles en HID++, el paquete instala una regla udev (`60-hwpulse-logitech.rules`) que da al usuario de la sesión activa acceso a los nodos `hidraw` de los mouses y teclados Logitech, como hace solaar. Ese nodo también lleva lo que se escribe en el teclado, así que cualquier programa de la sesión podría leerlo, no solo HwPulse. Para quitar ese acceso, con lo que se pierden la batería por HID++ y los ajustes de los periféricos, ejecuta `sudo ln -s /dev/null /etc/udev/rules.d/60-hwpulse-logitech.rules` y reinicia. Si tienes solaar instalado, su regla (`60-solaar.rules`) da ese mismo acceso a todos los dispositivos Logitech, receptores incluidos, así que enmascarar solo la de HwPulse no cambia nada.

**Preferencias.** En la app, menú ☰ → Preferencias (Ctrl+,): frecuencia de actualización, modo batería y alertas con sus umbrales.

**Autoprueba del SSD.** En la página Almacenamiento, el botón "Iniciar" de la fila "Última autoprueba" lanza la autoprueba corta del NVMe (unos minutos, sin tocar los datos). GNOME pide la contraseña de administrador; HwPulse no la ve. Desde la terminal: `hwpulse selftest nvme0n1`.

## Componentes

| Componente | Paquete | Qué hace |
|---|---|---|
| `hwpulsed` | `hwpulse-daemon` | Daemon de usuario: lee el hardware y lo sirve por D-Bus |
| `hwpulse-privd` | `hwpulse-privd` | Servicio de sistema opcional para los datos que necesitan privilegios |
| `hwpulse` | `hwpulse-cli` | Cliente de terminal |
| `hwpulse-app` | `hwpulse-app` | App de escritorio (GTK4 + libadwaita) |
| Extensión GNOME | `gnome-shell-extension-hwpulse` | Indicador en la barra superior |

La interfaz está en inglés y en español; sigue el idioma de la sesión.

## Documentación

- [Plan de implementación](docs/PLAN.md)
- [Arquitectura](docs/ARCHITECTURE.md)
- [Decisiones de arquitectura](docs/adr/)
- [Cómo contribuir](CONTRIBUTING.md)

## Licencia

[GPL-3.0-or-later](LICENSE). Cada archivo de código lleva su encabezado `SPDX-License-Identifier`.
