# 0022 — Rendimiento fino: sin copias por ciclo, una conexión al bus del sistema y procesos más baratos

**Estado:** Aceptada · 2026-11-28 · Completa las reglas 2, 8 y 9 del [ADR 0004](0004-performance-rules.md) y el [ADR 0012](0012-processes.md) (lista de procesos)

## Contexto

La revisión de punta a punta ([ADR 0019](0019-hardware-left-alone.md), [ADR 0020](0020-no-reads-nobody-needs.md) y [ADR 0021](0021-correct-behaviour.md)) dejó para el final lo que no es un error, sino un gasto pequeño que se repite en cada ciclo:

- **Copias en cada envío.** Para cada muestra, el daemon copiaba los valores en una lista, después en un diccionario con una cadena nueva por cada id, y lo enviaba cliente a cliente. La regla 8 («sin reservas de memoria por ciclo») no se cumplía.
- **Lecturas de sysfs dobles.** Cada entero de sysfs costaba dos `pread` (el segundo para ver el final) y una copia de la ruta.
- **Textos de estado nuevos en cada lectura:** `active`, «Conectado» o el estado de la batería se creaban de nuevo aunque no cambiaran. NVIDIA, además, buscaba la GPU por su dirección PCI, que se copia en cada llamada.
- **Alertas:** la clave `regla:métrica` se formateaba con cada valor recibido.
- **La lista de procesos** (cada 2 s, con la página Procesos abierta):
  - el daemon hacía unas 14,5 llamadas al sistema por proceso: `read_to_string` agrega un `statx`, un `lseek` y un segundo `read` a cada archivo;
  - ordenaba `/proc` por nombre, reservando dos cadenas en cada comparación (unas 8000 por escaneo), cuando el cliente vuelve a ordenar la lista;
  - la app copiaba la lista entera y creaba dos cadenas en minúsculas en cada comparación, para mostrar solo 40 filas.
- **La extensión** compilaba una expresión regular por patrón con cada valor, y cada `AlertsChanged`, también el de una alerta que se dispara, pedía las reglas y volvía a pintar y medir la barra entera.
- **Historial reservado de antemano** para todas las métricas, también las de texto y las que nadie lee: 9,6 kB cada una.
- **Una conexión al bus del sistema por vigilante** (UPower, perfiles de energía, logind, UDisks2, BlueZ, fwupd, el servicio con privilegios, la lista de procesos), y otra nueva en cada reintento.
- **El servicio con privilegios** reabría el contador de RAPL en cada lectura, y cualquier usuario podía pedirle la E/S de todos los procesos en bucle: un escaneo completo de `/proc` por llamada, en un servicio con privilegios.

## Decisión

**La muestra se escribe directamente desde el estado.** El planificador entrega cada envío como una vista del estado (`Emission`, sin copias). El mensaje `Sample` se serializa a partir de ella con la misma firma que antes (`u t a{sv}`), así que los clientes no cambian. Todos los mensajes del ciclo salen en una sola escritura al socket (`send_all`). Una prueba comprueba que el mensaje se decodifica igual que el que declara la interfaz.

**Lecturas:**

- Un entero de sysfs se lee con un solo `pread` sobre un búfer de la pila. Solo un valor que llena el búfer se lee entero.
- Los textos de estado se crean una vez y se reutilizan mientras no cambian (`TextValue`).
- NVIDIA guarda el índice de la GPU en NVML mientras NVML está cargado.
- La clave de cada alerta vigilada se forma una vez.

**Lista de procesos:**

- `/proc` se recorre sin ordenar, con una ruta y un búfer reutilizados.
- Cada archivo se lee con un `read`: estos archivos de procfs entregan su contenido entero, así que una lectura más corta que el búfer es el final.
- El dueño de cada proceso se mira una sola vez.
- El mapa de los procesos del escaneo anterior se reutiliza.
- La app calcula cada clave de orden una vez, aparta las 40 filas que se ven y ordena solo esas. Los empates se resuelven por PID, para que las filas no salten entre refrescos.

Medido en el equipo de referencia, con 436 procesos y sin NVML: de unas 14,5 a unas 7 llamadas al sistema por proceso (ningún `statx` ni `lseek` tras el primer escaneo, la mitad de `read`), y de 6,5 a 5,2 ms por escaneo.

**Extensión:** cada patrón se compila una vez. Un `AlertsChanged` solo vuelve a colorear la barra si cambiaron los umbrales; si solo se disparó o se recuperó una alerta, no se toca.

**Historial:** la memoria de una métrica se reserva entera con su primera muestra numérica. Después, agregar una muestra no reserva nada. Las métricas de texto y las que nunca se leen no ocupan nada. No basta con mirar la unidad: hay métricas sin unidad que son números (`power.*.online`).

**Una conexión al bus del sistema** (`SystemBus`), compartida por todos los vigilantes del daemon y de los proveedores: UPower, perfiles de energía, logind, UDisks2, BlueZ, fwupd, el servicio con privilegios y la lista de procesos. Si se cierra (el bus se reinició), la siguiente petición abre otra. Un reintento reutiliza la conexión viva en vez de abrir una nueva. El daemon la crea y la pasa a los proveedores en `DiscoveryOptions`, sin estado global. La autoprueba SMART, una acción puntual que pide el usuario, abre una conexión propia y la cierra al terminar. El bus de sesión sigue con dos conexiones: la del daemon y la del compositor ([ADR 0018](0018-display-mode-from-compositor.md)).

**Servicio con privilegios:**

- Los contadores de RAPL se abren una vez y se releen desde el principio.
- La E/S de los procesos se lee con un `read` por archivo.
- Una petición que llega a menos de 1 s del último escaneo recibe ese escaneo. Pedirla en bucle cuesta, como mucho, un escaneo por segundo.

## Consecuencias

- La regla 8 se cumple en el envío y en las lecturas periódicas. Siguen reservando memoria, por naturaleza, el propio mensaje D-Bus y la respuesta de `GetProcesses`, que lleva cadenas.
- `GetProcesses` ya no garantiza un orden (antes salía por PID). Los dos clientes, la app y `hwpulse top`, ordenan por su cuenta.
- El mismo error de un servicio del sistema (BlueZ o fwupd sin instalar) ya no abre y cierra una conexión en cada reintento.
- Dos peticiones de E/S de procesos a menos de 1 s reciben los mismos contadores. El daemon pide cada 2 s, así que siempre recibe uno nuevo.
- Se queda como está: la extensión mide el ancho de la barra en cada cambio de texto, porque Clutter tiene que calcular esos anchos de todos modos para dibujarla.

## Alternativas descartadas

- **Una conexión global en el crate de proveedores** (`static`): las pruebas crean un runtime de Tokio cada una, y una conexión creada en uno no sirve en otro.
- **Mantener abiertos los archivos de `/proc/<pid>`:** con cientos de procesos agotaría el límite de descriptores (1024 por defecto), y los procesos que terminan los invalidan.
- **Elegir qué métricas tienen historial por su unidad:** dejaría sin gráfica las que no tienen unidad pero sí son números.
