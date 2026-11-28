# 0019 — Dejar en paz al hardware: suspensión, sensores, SSD y periféricos

**Estado:** Aceptada · 2026-11-28 · Concreta la regla 6 del [ADR 0004](0004-performance-rules.md) («No despertar dispositivos») y amplía el [ADR 0011](0011-peripheral-settings.md) (escrituras en los periféricos)

## Contexto

Una revisión del código de punta a punta encontró lecturas que despiertan o desgastan el hardware, aunque cumplían la letra de la regla 6:

- **GPU que no vuelven a dormirse.** `amdgpu` toma una referencia de *runtime PM* en cada lectura (`gpu_busy_percent` y todos los sensores hwmon), y el contador RC6 de `i915` también. Eso despierta una GPU suspendida y, si está despierta, reinicia la cuenta atrás de su autosuspensión (5 s en `amdgpu`, 10 s en `i915`). La barra lee cada segundo, así que una GPU dedicada AMD de un portátil híbrido no volvía a suspenderse en toda la sesión. Solo se comprobaba el texto exacto `suspended`, así que tampoco se respetaban `suspending` ni `resuming`.
- **Sensores hwmon que despiertan su dispositivo.** El proveedor genérico leía cualquier chip:
  - `drivetemp` pregunta al disco SATA, y en algunos discos eso reinicia el temporizador que los detiene;
  - los chips Wi-Fi (`iwlwifi`, `mt79xx`, `ath1xk`) envían un comando a su firmware;
  - el hwmon de una GPU Intel dedicada (`i915`, `xe`) la saca de la suspensión.
- **NVMe.** Al pedir un sensor se leían todos (dos comandos al SSD cada 10 s, día y noche, por la alerta de temperatura). Además, cada 5 minutos se forzaba una lectura aunque el disco estuviera inactivo.
- **NVML** se quedaba cargado (19 MB) mientras la GPU dormía.
- **Logitech:**
  - HwPulse y solaar usaban el mismo identificador de software HID++, `0x0B`. Con los dos abiertos sobre el mismo dispositivo, una respuesta a solaar podía tomarse como propia, y el índice de característica de esa respuesta mandar el siguiente «get» de HwPulse a otra característica, donde la misma función puede ser un «set» (cambiar el canal de Easy-Switch, desactivar el desplazamiento de alta resolución).
  - La respuesta «dispositivo inalcanzable» del receptor no se reconocía, así que cada petición a un dispositivo apagado esperaba su segundo y medio.
  - Una lectura a medias se guardaba como si fuera completa.
  - Los nodos se identificaban por su nombre `hidrawN`, que el kernel reutiliza.
  - Un dispositivo apagado al iniciar sesión, detrás de un receptor, no se volvía a leer nunca.
- **Servicios arrancados por HwPulse.** Las llamadas a BlueZ, fwupd y UDisks2 permitían la activación por D-Bus. Si el usuario había parado Bluetooth para ahorrar batería, HwPulse podía volver a arrancarlo y encender el adaptador; si fwupd no estaba en marcha, HwPulse lo arrancaba y fwupd sondeaba los dispositivos.
- **Bucle de reinicios.** systemd reiniciaba cada 5 s un daemon que fallaba al arrancar, sin límite, y cada arranque descubría todo el hardware, con lecturas HID++ de cada Logitech.

## Decisión

**Dispositivos que se suspenden solos** (`runtime_pm.rs`). Antes de leer una GPU o el chip hwmon de un dispositivo con *runtime PM*, el proveedor pregunta su estado:

- **Dormido** (`suspended`, `suspending`, `resuming` o `error`): no se lee nada. NVML se descarga mientras no haya ninguna GPU NVIDIA despierta.
- **En uso por otro** (uso de la GPU por encima de 0; en la iGPU, por encima del 10 %, porque su estimación por RC6 da un 3–4 % a una GPU despierta sin trabajo): se lee al ritmo del suscriptor. El dispositivo está despierto de todos modos y la lectura no le cuesta nada.
- **Despierto pero inactivo**, si el driver le deja suspenderse (`power/control` es `auto`): como mucho una lectura por periodo de autosuspensión más 1 s (`power/autosuspend_delay_ms`, o 10 s si el driver no lo publica, como NVIDIA). Entre dos lecturas se repiten los últimos valores, así el dispositivo tiene tiempo de dormirse.
- Con `power/control` en `on` el dispositivo nunca se suspende y nada cambia: es el caso de la GPU NVIDIA del equipo de referencia.

El uso de la GPU se lee aunque no se muestre, porque es lo que dice si leer al ritmo completo es gratis. `power/control` se relee cada vez, porque `powertop` o TLP lo cambian. El chip hwmon de un dispositivo sin *runtime PM* propio sigue al ancestro más cercano que lo tenga (la tarjeta PCI o el dispositivo USB). La iGPU ya no lee el contador RC6 al descubrirla.

**Chips que nunca se ofrecen:** `drivetemp`, los chips Wi-Fi (`iwlwifi*`, `mt76*`, `mt79*`, `ath10k*`, `ath11k*`, `ath12k*`) y el hwmon de las GPU Intel dedicadas (`i915*`, `xe`). La temperatura de los discos SATA sigue llegando por SMART (UDisks2), que no los despierta.

**NVMe:** un comando por sensor pedido, nunca a un disco sin actividad en `/proc/diskstats` desde la última lectura, y como mucho uno cada 10 s por disco, lo imponga o no el planificador. Un disco inactivo muestra su última temperatura, por antigua que sea. Un disco que no aparece en `diskstats` se lee una sola vez.

**HID++:**

- Identificador de software `0x0C`, libre según la lista que mantiene solaar (`0x01` el kernel, `0x07` OpenRGB, `0x0A` LGSTrayEx, `0x0B` solaar, `0x0D` G HUB, `0x0F` el firmware).
- La respuesta «inalcanzable» (`0x8F`) del receptor cuenta como error.
- Tras un tiempo de espera agotado o un «inalcanzable», no se envía nada más en esa sesión, y una lectura que se queda a medias se descarta y se reintenta más tarde.
- Los índices de característica se piden una vez por sesión, no una vez por uso.
- Los nodos se identifican por su instancia HID (`0005:046D:B042.0009`), que el kernel no reutiliza, y antes de escribir se comprueba que el nodo sigue siendo el mismo dispositivo.
- No se escribe un valor que el dispositivo ya tiene, ni un cambio que el cliente ha dejado de esperar.
- Un dispositivo que no respondió recibe un intento más cuando aparece o cambia su batería: es la señal de que el receptor lo ve conectado.

**Servicios del escritorio:** las llamadas a BlueZ, fwupd y UDisks2 llevan `NO_AUTO_START`, como ya hacía la de Mutter. Un servicio que no está en marcha responde `ServiceUnknown`, y el vigilante lo vuelve a intentar más tarde sin arrancarlo. Solo el primer fallo se registra a nivel `info`; los reintentos, a nivel `debug`, porque cada línea del registro acaba escrita en el SSD.

**Arranque:**

- El daemon comprueba que el nombre del bus está libre antes de descubrir el hardware: un segundo daemon termina sin haber leído nada.
- La unidad de systemd admite como mucho tres arranques en cinco minutos.

## Consecuencias

- Una GPU de portátil híbrido vuelve a suspenderse con la barra visible. Mientras está despierta pero inactiva, sus valores se actualizan cada 6 s (AMD), 11 s (Intel) o 11 s (NVIDIA con RTD3) en vez de cada segundo. En cuanto alguien la usa, vuelven al ritmo normal.
- **Sin probar en hardware real:**
  - el comportamiento en AMD, Intel Arc y discos SATA sale del código del kernel y de su documentación, no de una medición: el equipo de referencia solo tiene la iGPU Intel (`control=auto`, 10 s) y una NVIDIA con `control=on`;
  - con RTD3, el periodo de inactividad de NVIDIA no se publica, y los 10 s supuestos son una estimación;
  - `Nvml::init` se conecta a todas las GPU NVIDIA: con dos, arrancarlo mientras una duerme podría despertarla. `NO_ATTACH` no sirve: con él, NVML no ve ninguna GPU (comprobado en el equipo de referencia).
- La alerta de temperatura del SSD envía la mitad de comandos al disco y ninguno mientras está inactivo.
- Los periféricos Logitech pueden compartir el dispositivo con solaar sin que uno confunda las respuestas del otro, y un dispositivo apagado ya no bloquea al resto durante decenas de segundos.
- Un fallo persistente al arrancar se queda en tres intentos, sin lecturas de hardware en ellos si la causa es que ya hay un daemon.

## Alternativas descartadas

- **Leer las GPU despiertas a cualquier ritmo:** es lo que impedía que se durmieran.
- **Dejar de leer una GPU despierta e inactiva:** la barra mostraría un valor que no cambia nunca. Una lectura por periodo de suspensión es lo máximo que no la mantiene despierta.
- **Una lista de chips hwmon permitidos:** dejaría fuera los sensores de placas que no se conocen; los chips problemáticos son pocos y se reconocen por el nombre.
- **Que el usuario elija el identificador HID++:** el problema es de coordinación entre programas, y solaar ya publica qué valores usa cada uno.
- **Arrancar los servicios para tener sus datos:** HwPulse muestra lo que el sistema ya hace, no cambia lo que hace.
