# 0024 — Sin vista de procesos: solo los procesos de la GPU

**Estado:** Aceptada · 2026-11-29 · Reemplaza el [ADR 0012](0012-processes.md) (vista de procesos) y el [ADR 0016](0016-process-applications.md) (a qué aplicación pertenece cada proceso); matiza el [ADR 0003](0003-privilege-model.md), el [ADR 0014](0014-ui-coherence.md), el [ADR 0022](0022-fine-performance.md) y el [ADR 0023](0023-minor-hardening.md)

## Contexto

La página Procesos ([ADR 0012](0012-processes.md)) y `hwpulse top` mostraban la CPU, la memoria, el disco y la GPU de cada proceso. Ubuntu y Zorin ya traen el Monitor del sistema de GNOME, que muestra la CPU, la memoria y el disco de cada proceso. HwPulse es un monitor del hardware, y la vista de procesos era lo que más se alejaba de eso:

- **Mucho código que no es de hardware:** unas 2000 líneas en cuatro archivos propios, más partes de la interfaz D-Bus, del CLI, de la unidad de systemd y de polkit.
- **Era la única razón de varios permisos del servicio con privilegios:**
  - `CAP_SYS_PTRACE`;
  - una acción de polkit;
  - un archivo de estado en `/var/lib/hwpulse`;
  - y ver los procesos de otros usuarios (`ProtectProc=ptraceable`).
- **Logos de terceros:** los iconos de herramientas (Python, PHP, Docker…) eran logos de otros proyectos, cada uno con sus normas de marca.

El Monitor del sistema no muestra una cosa: qué procesos usan la GPU NVIDIA y cuánta VRAM ocupa cada uno. Eso sí es información del hardware. Por ejemplo, dice qué mantiene despierta la GPU dedicada.

## Decisión

**Se quitan** la página Procesos, `hwpulse top`, `GetProcesses`, `GetRootProcesses`, `SetRootProcesses` y la E/S de los procesos en el servicio con privilegios (`GetProcessIo` y la opción de los procesos del sistema).

**Se conservan los procesos de la GPU:**

- `GetGpuProcesses() → a(sussdts)`: GPU, PID, nombre, usuario, uso, VRAM y aplicación, uno por proceso y GPU.
- Lleva la GPU (`nvidia0`) porque un equipo puede tener varias. Por ahora solo las NVIDIA dan sus procesos (NVML).
- La página Gráficos los muestra bajo las gráficas de cada GPU NVIDIA, ordenados por VRAM. Se actualizan cada 2 s solo mientras esa página está a la vista.

**Cómo se leen:**

- **Uso y VRAM, de NVML.** Se aplican las mismas reglas que a las métricas de la GPU ([ADR 0019](0019-hardware-left-alone.md)):
  - una GPU dormida no se consulta, porque ningún proceso la está usando;
  - una GPU inactiva se consulta una vez por periodo de inactividad;
  - NVML se descarga cuando no hay ninguna GPU NVIDIA despierta, y 15 s después de la última petición.
- **Nombre, usuario y aplicación, de `/proc/<pid>`:** `comm` (y `cmdline` si el nombre está cortado), el dueño del directorio (y `status` si es root) y `cgroup`. Todos se pueden leer sin permisos, también los de procesos de root.
- **El icono** sale del nombre o de la unidad de systemd, como en el [ADR 0016](0016-process-applications.md). Ya no se suben los ancestros, porque la lista solo tiene los procesos de la GPU, y desaparecen los iconos de herramientas.
- **Medido en el equipo de referencia:** unos 2,3 ms por consulta con 7 procesos en la GPU. Antes, un escaneo completo de `/proc` tardaba unos 9 ms.

**El servicio con privilegios suelta todas sus capacidades** en cuanto abre sus fuentes, antes de crear el runtime. Ya nada las necesita después.

- La unidad solo le da `CAP_DAC_READ_SEARCH` y `CAP_PERFMON`.
- Oculta los procesos ajenos (`ProtectProc=invisible`).
- Desaparecen `StateDirectory` y la acción de polkit `dev.hwpulse.root-processes`.
- Al actualizar, el paquete borra el archivo de estado de la versión anterior.

## Consecuencias

- La página Gráficos dice qué procesos usan la GPU NVIDIA, también los de root, sin pedir contraseña. Para ver la CPU, la memoria o el disco de cada proceso está el Monitor del sistema.
- El servicio con privilegios sirve peticiones sin ninguna capacidad y sin poder ver otros procesos. Ya no tiene ninguna acción que pida contraseña.
- La barra lateral pierde Procesos; en Herramientas queda la página HwPulse.
- `hwpulse top` ya no existe. Para ver los procesos de la GPU desde la terminal está `nvidia-smi`.
- La interfaz D-Bus cambia sin compatibilidad hacia atrás. Sus únicos clientes son la app y el CLI, que van en el mismo paquete.

## Alternativas descartadas

- **Mantener la vista de procesos:** duplica lo que ya trae el sistema y obliga a mantener permisos que solo sirven para eso.
- **Procesos de las GPU Intel y AMD:** el kernel los da en `/proc/<pid>/fdinfo` de cada archivo abierto. Habría que recorrer todos los procesos, y los de otros usuarios necesitan `CAP_SYS_PTRACE`, justo lo que se quita.
- **Un comando `hwpulse` para los procesos de la GPU:** `nvidia-smi` ya los muestra en la terminal.
