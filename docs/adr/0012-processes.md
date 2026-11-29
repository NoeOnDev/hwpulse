# 0012 — Vista de procesos y E/S de los procesos del sistema

**Estado:** Reemplazada por el [ADR 0024](0024-gpu-processes-only.md) · 2026-11-27 · Concreta la opción de "procesos de root" del [ADR 0003](0003-privilege-model.md)

## Contexto

El plan preveía ver por proceso el uso de CPU, memoria, disco y GPU, incluidos los procesos de root, con un permiso extra opcional. En el equipo de referencia hay unos 620 procesos, 341 de ellos de root (servicios del sistema, contenedores, bases de datos…).

- **Qué se puede leer sin permisos:** `/proc/<pid>/stat` (CPU y memoria) de todos los procesos, y `/proc/<pid>/io` (disco) solo de los propios. El de otros usuarios necesita `CAP_SYS_PTRACE`.
- **GPU:** NVML da el uso de la GPU y la VRAM de cada proceso, de cualquier usuario, sin permisos.
- **El servicio con privilegios** no veía otros procesos (`ProtectProc=invisible`) y su filtro de llamadas prohibía `capset` (grupo `@privileged`).

## Decisión

**Los procesos no son métricas.** Aparecen y desaparecen cada segundo, así que no entran en el registro ni en las suscripciones. El daemon ofrece `GetProcesses()`, que devuelve todos los procesos menos los hilos del kernel. Las tasas de CPU, disco y GPU se miden entre dos llamadas consecutivas. Solo se escanea cuando alguien lo pide: la página Procesos de la app lo hace cada 2 s mientras está visible, y `hwpulse top` hace dos llamadas separadas por un segundo.

- **Datos por proceso:** PID, nombre, usuario (`/etc/passwd`), CPU (% del procesador entero desde el [ADR 0014](0014-ui-coherence.md); antes, de un núcleo, como `top`), memoria residente, lectura y escritura de disco (B/s), uso de GPU (SM de NVIDIA, %) y VRAM.
- **GPU:** NVML se carga solo si la GPU está despierta (no se despierta una GPU en reposo, ADR 0004) y se libera 15 s después de la última petición, junto con los contadores.
- **Disco de otros usuarios:** no se intenta leer, porque el kernel lo deniega siempre. Se muestra "—" salvo que esté activada la opción siguiente.

**Opción "E/S de disco de los procesos del sistema"**, desactivada por defecto:

- La unidad de `hwpulse-privd` incluye `CAP_SYS_PTRACE`, pero **el servicio lo descarta al arrancar** (`capset`) salvo que exista `/var/lib/hwpulse/root-processes` (`StateDirectory`, que solo puede escribir el usuario `hwpulse`). `capset` se permite en el filtro porque, con `NoNewPrivileges`, solo sirve para quitar permisos.
- `ProtectProc=ptraceable`: sin el permiso, el servicio sigue sin ver procesos ajenos.
- **Activarla:** el interruptor de la página Procesos llama al daemon, que llama a `SetRootProcesses(true)` del servicio. Este pide autorización a polkit (acción `dev.hwpulse.root-processes`, `auth_admin_keep`), que muestra el diálogo de contraseña de GNOME. HwPulse nunca ve la contraseña. Con la autorización, el servicio guarda el archivo y sale; la siguiente llamada lo arranca con el permiso.
- **La política de polkit declara como propietario de la acción al usuario `hwpulse`** (anotación `org.freedesktop.policykit.owner`). Sin ella, polkit solo deja a root preguntar por la autorización de otro proceso, y el servicio corre como `hwpulse`. Así lo comprobó la primera prueba: "Only trusted callers … can use CheckAuthorization()".
- **Desactivarla** no pide contraseña, porque solo quita un permiso. El servicio borra el archivo y sale.
- **Con la opción activa**, `GetProcessIo()` devuelve `(pid, read_bytes, write_bytes)` de todos los procesos, y el daemon los usa para los que no puede leer.

## Consecuencias

- **Coste:** cada escaneo tarda unos 9 ms (7 ms en `/proc` y 2 ms en NVML). Con la página abierta, el daemon usa cerca del 0,5 % de un núcleo; con ella cerrada, nada. El coste de `/proc` es el que genera el kernel al servir `stat` de 620 procesos, el mismo que paga `top`.
- **Probado en el equipo de referencia:**
  - Uso de GPU y VRAM de procesos de root (un servicio de visión artificial: 20–30 % y 334 MiB) y de Xorg (357 MiB) sin permisos extra.
  - E/S de disco de los procesos propios.
  - El interruptor completo, instalado:
    - El servicio arranca con solo `cap_dac_read_search` y `cap_perfmon`.
    - Al activarlo, GNOME pidió la contraseña y el servicio se reinició con `cap_sys_ptrace`; aparecieron las escrituras de servicios de root (más de 200 KiB/s).
    - Al desactivarlo no pidió contraseña y el servicio volvió a descartar el permiso.
- **Seguridad:**
  - Con la opción desactivada, el servicio con privilegios tiene en la práctica los mismos permisos que antes; solo cambia que `CAP_SYS_PTRACE` aparece en su conjunto límite (`CapabilityBoundingSet`).
  - Con la opción activa, cualquier usuario local puede consultar por el bus del sistema los contadores de disco de todos los procesos, igual que los vatios o la memoria. Son contadores, no contenidos.
  - Desactivarla no pide contraseña, así que otro usuario local podría apagarla.
- **No incluido:** uso de la GPU Intel o AMD por proceso (`fdinfo` de DRM). Exige recorrer los descriptores abiertos de cada proceso y es bastante más caro; en el equipo de referencia todo el trabajo gráfico va a la NVIDIA.

## Alternativas descartadas

- **Un servicio aparte con `CAP_SYS_PTRACE`, activado con `systemctl enable`:** dos diálogos de contraseña (gestionar archivos de unidad y gestionar unidades) y un proceso residente más.
- **Mantener el permiso siempre y no usarlo si está desactivado:** un fallo en el servicio podría usarlo; descartarlo al arrancar es más seguro.
- **Procesos como métricas:** cada proceso nuevo cambiaría el registro y obligaría a reconstruir los índices y avisar a los clientes continuamente.
