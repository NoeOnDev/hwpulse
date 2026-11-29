<p align="center">
  <img src="packaging/icons/hicolor/scalable/apps/io.github.NoeOnDev.HwPulse.svg" width="112" alt="">
</p>

<h1 align="center">HwPulse</h1>

<p align="center">
  A hardware monitor for GNOME: the essentials in the top bar, every detail in a desktop app, and the same data in your terminal.
</p>

<p align="center">
  <b>English</b> · <a href="README.es.md">Español</a>
</p>

https://github.com/user-attachments/assets/72714347-2181-4a1f-a997-907b96955256

HwPulse reads your hardware in real time without getting in its way: it never starts a process to read a value, never wakes a GPU or a wireless device that is asleep, reads only what is being shown or watched by an alert, and keeps its history in memory instead of writing it to the SSD.

It comes in parts, and you install only the ones you want:

- **A GNOME Shell extension** that shows the values you choose in the top bar, with a summary on click.
- **A desktop app** (GTK 4 and libadwaita) with a page per component, charts and history.
- **A terminal client**, `hwpulse`, to list, read, watch and export the same data.

All three talk to a small user daemon that does the reading.

## Screenshots

| | |
|---|---|
| ![Overview page](docs/media/overview.png) | ![Processor page](docs/media/processor.png) |
| **Overview.** One card per component; a click opens its page. | **Processor.** Usage and frequency of every thread, temperature of every core. |
| ![Storage page](docs/media/storage.png) | ![Peripherals page](docs/media/peripherals.png) |
| **Storage.** Activity, temperature and the health the SSD reports. | **Peripherals.** Batteries of mice, keyboards and headphones, and the settings of Logitech devices. |

<p align="center">
  <img src="docs/media/menu.png" width="45%" alt="The menu of the top bar">
  &nbsp;
  <img src="docs/media/preferences.png" width="45%" alt="The preferences of the extension">
</p>

<p align="center">
  The menu of the top bar, and the preferences where you choose what the bar and the menu show.
</p>

## What it reads

- **Processor** (Intel and AMD): usage and frequency in total and per thread, temperature of the package and of each core, power draw, load average.
- **Memory:** RAM and swap, and each module with its type, speed and slot.
- **Graphics:** Intel, NVIDIA and AMD GPUs: usage, temperature, power, VRAM and frequencies. On NVIDIA, the processes using the GPU.
- **Storage:** read and write rates, temperature, and the SMART health of NVMe drives: life used, spare, data written, power-on time, unsafe shutdowns.
- **Sensors:** board temperatures and fans.
- **Power:** battery charge, state, health and cycles; what the battery is drawing; chargers.
- **Peripherals:** batteries of wireless mice, keyboards and headphones; Bluetooth devices; settings of Logitech mice and keyboards.
- **Network, audio, displays, USB and PCI devices, system and firmware.**

It was developed and tested on an HP Victus 16 (Intel Core i5-11400H, Intel UHD and NVIDIA RTX 3050 Ti, NVMe SSD). The AMD processor and GPU support is written from the kernel's documentation and checked against synthetic data; it has not been tried on real AMD hardware yet. Reports from other machines are welcome.

## Install

HwPulse needs **GNOME Shell 46 to 50**. The packages are built on **Ubuntu 24.04**.

It is developed and used on Zorin OS 18 (GNOME 46). Anywhere else it was tested only in containers: the packages install and uninstall on Ubuntu 24.04 and 26.04, and the extension loads, shows the bar and its menu and opens its preferences on GNOME Shell 47 to 50.

Add the key that signs HwPulse's package repository:

```bash
sudo wget -O /etc/apt/keyrings/hwpulse.gpg https://noeondev.github.io/hwpulse/hwpulse-archive-keyring.gpg
```

Add the repository:

```bash
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/hwpulse.gpg] https://noeondev.github.io/hwpulse stable main" | sudo tee /etc/apt/sources.list.d/hwpulse.list
```

And install:

```bash
sudo apt update && sudo apt install hwpulse
```

Then log out and back in, and turn the extension on if it is not already:

```bash
gnome-extensions enable hwpulse@noeondev.github.io
```

New versions arrive with the updates of the system.

### Only one part

Every part is its own package, and brings along `hwpulse-daemon`, which does the reading.

| I want | Command |
|---|---|
| Everything | `sudo apt install hwpulse` |
| Only the top bar | `sudo apt install gnome-shell-extension-hwpulse` |
| Only the app | `sudo apt install hwpulse-app` |
| Only the terminal | `sudo apt install hwpulse-cli` |

`hwpulse-privd` is optional. It is a small system service that adds what needs privileges to read: the watts of the processor, the usage of the Intel GPU by engine and the details of the memory modules. Nothing else runs as root. `apt` installs it along with the daemon; to leave it out, name it with a minus sign:

```bash
sudo apt install hwpulse-cli hwpulse-privd-
```

### Without the repository

Download the `.deb` files of the [latest release](https://github.com/NoeOnDev/hwpulse/releases/latest) into an empty folder and, from that folder, install them:

```bash
sudo apt install ./*.deb
```

For only one part, download its package and `hwpulse-daemon`. Installed this way, new versions do not arrive on their own.

### Build it yourself

You need Rust (through `rustup`) and the development libraries listed in [CONTRIBUTING.md](CONTRIBUTING.md#requisitos).

```bash
git clone https://github.com/NoeOnDev/hwpulse.git && cd hwpulse
```

```bash
scripts/build-deb.sh
```

```bash
sudo apt install ./target/debian/*.deb
```

## Using it

### The top bar

By default the bar shows the usage and temperature of the processor, the usage of the RAM and the usage and temperature of the GPU. A value turns amber when it gets near its alert and red when it reaches it. If not everything fits, the bar hides the last values and says how many.

A click opens a summary with one row per component. A click on a row opens the app on that page.

In the preferences of the extension you choose the values of the bar, with a search and a live preview, whether each component gets an icon, a short tag or nothing, and which rows the menu has, in what order and with what values.

### The app

**HwPulse** is in the applications menu. Its Overview has a card per component, and each page has its charts (the last two minutes, with the value under the pointer), its details and, where it applies, its actions:

- **Graphics:** the processes using each NVIDIA GPU, with their usage and VRAM. A GPU that is asleep is not asked, so looking does not wake it.
- **Storage:** a button starts the short self-test of an NVMe drive. GNOME asks for the administrator password; HwPulse never sees it.
- **Peripherals:** "Configure…" opens the settings of each Logitech mouse or keyboard: sensitivity, polling rate, onboard profiles, SmartShift, scroll direction, Fn keys. They are saved on the device.
- **Export history:** every page with charts saves the last ten minutes of its values as CSV or JSON.

The preferences (☰ → Preferences) hold the update interval, the battery saver and the alerts.

### The terminal

```console
$ hwpulse get cpu.usage cpu.package.temp memory.usage 'gpu.*.temp' 'disk.*.temp'
Total usage                                     5.4 %   cpu.usage
Package temperature                             58 °C   cpu.package.temp
RAM usage                                      41.5 %   memory.usage
SSD temperature                                 42 °C   disk.nvme0n1.temp
GPU temperature                                 57 °C   gpu.nvidia0.temp
```

| Command | What it does |
|---|---|
| `hwpulse list` | Lists every value this computer offers |
| `hwpulse get 'gpu.*'` | Reads the matching ones once |
| `hwpulse watch` | Shows them live |
| `hwpulse export 'cpu.*' -o cpu.csv` | Saves their recent history |
| `hwpulse alerts` | Shows the alert rules and the active alerts |
| `hwpulse peripherals` | Shows the settings of the Logitech devices |
| `hwpulse stats` | Shows what each source costs to read |

`hwpulse --help` lists the rest.

### Alerts

The daemon sends a desktop notification, with or without the app open, when:

- the processor, the GPU or the SSD stays too hot for a minute;
- the SSD reports a problem or nears the end of its life;
- a peripheral runs low on battery;
- the computer was shut down unexpectedly.

The thresholds are in the preferences of the app, or in the terminal: `hwpulse alerts set cpu_temp --threshold 90`.

### On battery

With the laptop unplugged, or with GNOME's "Power Saver" profile, HwPulse reads and sends the data half as often. `hwpulse power --saver off` turns that off.

## Access to Logitech devices

To talk to Logitech mice and keyboards, the daemon's package installs a udev rule (`60-hwpulse-logitech.rules`) that gives the user of the active session access to their `hidraw` nodes, as Solaar does. That node also carries what is typed on the keyboard, so any program of your session could read it, not only HwPulse.

To take that access away, at the cost of the batteries read over HID++ and the settings of the peripherals:

```bash
sudo ln -s /dev/null /etc/udev/rules.d/60-hwpulse-logitech.rules
```

Then restart. If you have Solaar installed, its own rule gives the same access to every Logitech device, so masking only this one changes nothing.

## The parts

| Program | Package | What it does |
|---|---|---|
| `hwpulsed` | `hwpulse-daemon` | User daemon: reads the hardware and serves it over D-Bus |
| `hwpulse-privd` | `hwpulse-privd` | Optional system service for what needs privileges |
| `hwpulse` | `hwpulse-cli` | Terminal client |
| `hwpulse-app` | `hwpulse-app` | Desktop app |
| GNOME Shell extension | `gnome-shell-extension-hwpulse` | Values in the top bar and their menu |

The interface is in English and Spanish, and follows the language of your session.

<p align="center">
  <img src="docs/media/overview-es.png" width="70%" alt="The Overview page in Spanish">
</p>

## Documentation

The project's internal documentation is in Spanish:

- [Architecture](docs/ARCHITECTURE.md)
- [Architecture decisions](docs/adr/)
- [Implementation plan](docs/PLAN.md)
- [How to contribute](CONTRIBUTING.md)

## License

[GPL-3.0-or-later](LICENSE).
