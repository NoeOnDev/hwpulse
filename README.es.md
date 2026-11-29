<p align="center">
  <img src="packaging/icons/hicolor/scalable/apps/io.github.NoeOnDev.HwPulse.svg" width="112" alt="">
</p>

<h1 align="center">HwPulse</h1>

<p align="center">
  Un monitor de hardware para GNOME: lo esencial en la barra superior, todo el detalle en una app de escritorio y los mismos datos en la terminal.
</p>

<p align="center">
  <a href="README.md">English</a> · <b>Español</b>
</p>

https://github.com/user-attachments/assets/72714347-2181-4a1f-a997-907b96955256

HwPulse lee tu hardware en tiempo real sin estorbarle: nunca lanza un proceso para leer un valor, nunca despierta una GPU o un dispositivo inalámbrico que está en reposo, lee solo lo que se está mostrando o lo que vigila una alerta, y guarda su historial en memoria en vez de escribirlo en el SSD.

Viene en partes, y solo instalas las que quieras:

- **Una extensión de GNOME Shell** que muestra en la barra superior los valores que elijas, con un resumen al hacer clic.
- **Una app de escritorio** (GTK 4 y libadwaita) con una página por componente, gráficas e historial.
- **Un cliente de terminal**, `hwpulse`, para listar, leer, ver en vivo y exportar los mismos datos.

Las tres hablan con un daemon de usuario pequeño, que es el que lee.

## Capturas

Las capturas están en inglés; la interfaz también está en español.

| | |
|---|---|
| ![Página Resumen](docs/media/overview.png) | ![Página Procesador](docs/media/processor.png) |
| **Resumen.** Una tarjeta por componente; un clic abre su página. | **Procesador.** Uso y frecuencia de cada hilo, temperatura de cada núcleo. |
| ![Página Almacenamiento](docs/media/storage.png) | ![Página Periféricos](docs/media/peripherals.png) |
| **Almacenamiento.** Actividad, temperatura y la salud que informa el SSD. | **Periféricos.** Baterías de mouses, teclados y audífonos, y los ajustes de los dispositivos Logitech. |

<p align="center">
  <img src="docs/media/menu.png" width="45%" alt="El menú de la barra superior">
  &nbsp;
  <img src="docs/media/preferences.png" width="45%" alt="Las preferencias de la extensión">
</p>

<p align="center">
  El menú de la barra superior y las preferencias donde eliges qué muestran la barra y el menú.
</p>

## Qué lee

- **Procesador** (Intel y AMD): uso y frecuencia en total y por hilo, temperatura del paquete y de cada núcleo, consumo, carga media.
- **Memoria:** RAM y swap, y cada módulo con su tipo, velocidad y ranura.
- **Gráficos:** GPU Intel, NVIDIA y AMD: uso, temperatura, consumo, VRAM y frecuencias. En NVIDIA, los procesos que usan la GPU.
- **Almacenamiento:** lectura y escritura, temperatura y la salud SMART de las unidades NVMe: vida útil gastada, reserva, datos escritos, tiempo encendido, apagados inesperados.
- **Sensores:** temperaturas de la placa y ventiladores.
- **Energía:** carga, estado, salud y ciclos de la batería; lo que consume la batería; cargadores.
- **Periféricos:** baterías de mouses, teclados y audífonos inalámbricos; dispositivos Bluetooth; ajustes de mouses y teclados Logitech.
- **Red, audio, pantallas, dispositivos USB y PCI, sistema y firmware.**

Se desarrolló y se probó en una HP Victus 16 (Intel Core i5-11400H, Intel UHD y NVIDIA RTX 3050 Ti, SSD NVMe). El soporte de procesadores y GPU AMD está escrito a partir de la documentación del kernel y comprobado con datos sintéticos; todavía no se ha probado en hardware AMD real. Se agradecen los reportes de otros equipos.

## Instalar

HwPulse necesita **GNOME Shell 46 a 50**. Los paquetes se construyen en **Ubuntu 24.04**.

Se desarrolla y se usa en Zorin OS 18 (GNOME 46). En cualquier otro sistema solo se probó en contenedores: los paquetes se instalan y se quitan en Ubuntu 24.04 y 26.04, y la extensión carga, muestra la barra y su menú y abre sus preferencias en GNOME Shell 47 a 50.

Agrega la llave que firma el repositorio de paquetes de HwPulse:

```bash
sudo wget -O /etc/apt/keyrings/hwpulse.gpg https://noeondev.github.io/hwpulse/hwpulse-archive-keyring.gpg
```

Agrega el repositorio:

```bash
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/hwpulse.gpg] https://noeondev.github.io/hwpulse stable main" | sudo tee /etc/apt/sources.list.d/hwpulse.list
```

E instala:

```bash
sudo apt update && sudo apt install hwpulse
```

Después cierra la sesión y vuelve a entrar, y activa la extensión si no lo estaba:

```bash
gnome-extensions enable hwpulse@noeondev.github.io
```

Las versiones nuevas llegan con las actualizaciones del sistema.

### Solo una parte

Cada parte es un paquete, y trae consigo `hwpulse-daemon`, que es el que lee.

| Quiero | Comando |
|---|---|
| Todo | `sudo apt install hwpulse` |
| Solo la barra superior | `sudo apt install gnome-shell-extension-hwpulse` |
| Solo la app | `sudo apt install hwpulse-app` |
| Solo la terminal | `sudo apt install hwpulse-cli` |

`hwpulse-privd` es opcional. Es un servicio de sistema pequeño que agrega lo que necesita privilegios para leerse: los vatios del procesador, el uso de la GPU Intel por motor y los detalles de los módulos de memoria. Nada más se ejecuta como root. `apt` lo instala junto con el daemon; para dejarlo fuera, nómbralo con un signo menos:

```bash
sudo apt install hwpulse-cli hwpulse-privd-
```

### Sin el repositorio

Descarga los archivos `.deb` de la [última versión](https://github.com/NoeOnDev/hwpulse/releases/latest) en una carpeta vacía y, desde esa carpeta, instálalos:

```bash
sudo apt install ./*.deb
```

Para una sola parte, descarga su paquete y `hwpulse-daemon`. Instaladas así, las versiones nuevas no llegan solas.

### Compilarlo

Hacen falta Rust (con `rustup`) y las librerías de desarrollo que lista [CONTRIBUTING.md](CONTRIBUTING.md#requisitos).

```bash
git clone https://github.com/NoeOnDev/hwpulse.git && cd hwpulse
```

```bash
scripts/build-deb.sh
```

```bash
sudo apt install ./target/debian/*.deb
```

## Cómo se usa

### La barra superior

Por defecto la barra muestra el uso y la temperatura del procesador, el uso de la RAM y el uso y la temperatura de la GPU. Un valor se pone en ámbar al acercarse a su alerta y en rojo al alcanzarla. Si no cabe todo, la barra oculta los últimos valores y dice cuántos.

Un clic abre un resumen con una fila por componente. Un clic en una fila abre la app en esa página.

En las preferencias de la extensión eliges los valores de la barra, con buscador y vista previa en vivo, si cada componente lleva un icono, una etiqueta corta o nada, y qué filas tiene el menú, en qué orden y con qué valores.

### La app

**HwPulse** está en el menú de aplicaciones. Su Resumen tiene una tarjeta por componente, y cada página tiene sus gráficas (los últimos dos minutos, con el valor bajo el cursor), sus detalles y, donde aplica, sus acciones:

- **Gráficos:** los procesos que usan cada GPU NVIDIA, con su uso y su VRAM. A una GPU en reposo no se le pregunta, así que mirar no la despierta.
- **Almacenamiento:** un botón inicia la autoprueba corta de una unidad NVMe. GNOME pide la contraseña de administrador; HwPulse nunca la ve.
- **Periféricos:** «Configurar…» abre los ajustes de cada mouse o teclado Logitech: sensibilidad, tasa de sondeo, perfiles internos, SmartShift, sentido del desplazamiento, teclas Fn. Se guardan en el dispositivo.
- **Exportar historial:** cada página con gráficas guarda los últimos diez minutos de sus valores en CSV o JSON.

Las preferencias (☰ → Preferencias) tienen la frecuencia de actualización, el modo batería y las alertas.

### La terminal

```console
$ hwpulse get cpu.usage cpu.package.temp memory.usage 'gpu.*.temp' 'disk.*.temp'
Uso total                                       5.4 %   cpu.usage
Temperatura del paquete                         62 °C   cpu.package.temp
Uso de RAM                                     41.4 %   memory.usage
Temperatura del SSD                             41 °C   disk.nvme0n1.temp
Temperatura de la GPU                           58 °C   gpu.nvidia0.temp
```

| Comando | Qué hace |
|---|---|
| `hwpulse list` | Lista todos los valores que ofrece este equipo |
| `hwpulse get 'gpu.*'` | Lee una vez los que coincidan |
| `hwpulse watch` | Los muestra en vivo |
| `hwpulse export 'cpu.*' -o cpu.csv` | Guarda su historial reciente |
| `hwpulse alerts` | Muestra las reglas de alerta y las alertas activas |
| `hwpulse peripherals` | Muestra los ajustes de los dispositivos Logitech |
| `hwpulse stats` | Muestra cuánto cuesta leer cada fuente |

`hwpulse --help` lista el resto (la ayuda está en inglés).

### Alertas

El daemon envía una notificación del escritorio, con la app abierta o no, cuando:

- el procesador, la GPU o el SSD siguen demasiado calientes durante un minuto;
- el SSD informa de un problema o se acerca al final de su vida útil;
- un periférico se queda con poca batería;
- el equipo se apagó de forma inesperada.

Los umbrales están en las preferencias de la app, o en la terminal: `hwpulse alerts set cpu_temp --threshold 90`.

### Con batería

Con la laptop desconectada de la corriente, o con el perfil «Ahorro de energía» de GNOME, HwPulse lee y envía los datos la mitad de veces. `hwpulse power --saver off` lo desactiva.

## Acceso a los dispositivos Logitech

Para hablar con los mouses y teclados Logitech, el paquete del daemon instala una regla udev (`60-hwpulse-logitech.rules`) que da al usuario de la sesión activa acceso a sus nodos `hidraw`, como hace Solaar. Ese nodo también lleva lo que se escribe en el teclado, así que cualquier programa de tu sesión podría leerlo, no solo HwPulse.

Para quitar ese acceso, a costa de las baterías que se leen por HID++ y de los ajustes de los periféricos:

```bash
sudo ln -s /dev/null /etc/udev/rules.d/60-hwpulse-logitech.rules
```

Después reinicia. Si tienes Solaar instalado, su propia regla da ese mismo acceso a todos los dispositivos Logitech, así que enmascarar solo esta no cambia nada.

## Las partes

| Programa | Paquete | Qué hace |
|---|---|---|
| `hwpulsed` | `hwpulse-daemon` | Daemon de usuario: lee el hardware y lo sirve por D-Bus |
| `hwpulse-privd` | `hwpulse-privd` | Servicio de sistema opcional para lo que necesita privilegios |
| `hwpulse` | `hwpulse-cli` | Cliente de terminal |
| `hwpulse-app` | `hwpulse-app` | App de escritorio |
| Extensión de GNOME Shell | `gnome-shell-extension-hwpulse` | Valores en la barra superior y su menú |

La interfaz está en inglés y en español, y sigue el idioma de tu sesión.

<p align="center">
  <img src="docs/media/overview-es.png" width="70%" alt="La página Resumen en español">
</p>

## Documentación

- [Arquitectura](docs/ARCHITECTURE.md)
- [Decisiones de arquitectura](docs/adr/)
- [Plan de implementación](docs/PLAN.md)
- [Cómo contribuir](CONTRIBUTING.md)

## Licencia

[GPL-3.0-or-later](LICENSE).
