# 0008 — Preferencias de la app y autoprueba SMART

**Estado:** Aceptada · 2026-11-27

## Contexto

La Fase 7c agrega una ventana de preferencias a la app y el botón para lanzar la autoprueba corta del SSD, que quedó pendiente en la Fase 5.

- **Ajustes repartidos:** algunos son de la app (cada cuánto se actualiza la página visible) y otros del daemon (alertas en el ADR 0006, modo batería en el ADR 0007).
- **Primera acción sobre el hardware:** la autoprueba es lo primero que HwPulse *pide hacer* al hardware en lugar de solo leerlo, y además requiere la contraseña de administrador.

## Decisión

### Dónde vive cada ajuste

| Ajuste | Dónde se guarda | Quién lo cambia |
|---|---|---|
| Frecuencia de la página visible (0,5, 1 o 2 s) | GSettings `dev.hwpulse.HwPulse`, clave `refresh-interval` | La app |
| Reglas de alertas y umbrales | `~/.config/hwpulse/alerts.toml` (ADR 0006) | El daemon, a petición por D-Bus |
| Modo batería | `~/.config/hwpulse/daemon.toml` (ADR 0007) | El daemon, a petición por D-Bus |

La app usa GSettings porque ya enlaza GIO y es lo habitual en GNOME. Los ajustes del daemon se quedan en el daemon, que es quien los aplica aunque la app esté cerrada.

La ventana de preferencias (`AdwPreferencesDialog`) tiene dos páginas:

- **General:** la frecuencia de actualización y el modo batería.
- **Alertas:** un interruptor por regla y, en las que tienen umbral, un selector numérico limitado al rango que acepta el daemon (`ListAlertRules` devuelve ahora el mínimo y el máximo).

Los umbrales se guardan 600 ms después del último cambio, para no escribir el archivo en cada paso del selector.

Sin el esquema instalado (por ejemplo con `cargo run` antes de `scripts/dev-install.sh`), la app usa los valores por defecto y no guarda los cambios.

### Autoprueba SMART

- **Recorrido de la petición:** la app llama a `StartSelfTest(disco)` del daemon, que llama a `hwpulse_providers::start_self_test`. Esta pide a UDisks2 `NVMe.Controller.SmartSelftestStart("short")` con la marca `ALLOW_INTERACTIVE_AUTH`.
- **Autorización:** polkit pide la contraseña de administrador con el diálogo de GNOME, porque la política de UDisks2 es `auth_admin_keep`. **HwPulse nunca ve ni guarda la contraseña.**
- **Solo la prueba corta:** dura unos minutos y no toca los datos. La larga, que en un NVMe puede llevar más de una hora, no se ofrece.
- **Progreso:** se ve en la métrica `disk.<nombre>.smart.selftest` ("En curso (82% completado)"), que ya llegaba por los cambios de propiedades de UDisks2. Mientras la prueba está en curso, el botón se desactiva.
- **Desde la terminal:** `hwpulse selftest nvme0n1`.

La acción pasa por el daemon y no la hace la app directamente para respetar la regla de [ARCHITECTURE.md](../ARCHITECTURE.md): los clientes solo hablan con el daemon. Además, es el proveedor SMART quien sabe a qué objeto de UDisks2 corresponde cada disco. Es la única función de `hwpulse-providers` que pide algo en lugar de leer.

### Un solo daemon por sesión

Al probar esta fase apareció un fallo: zbus pide el nombre del bus por defecto con `ALLOW_REPLACEMENT | REPLACE_EXISTING`. Un segundo `hwpulsed`, por ejemplo uno arrancado por activación D-Bus mientras corría el de desarrollo, se quedaba con el nombre y el primero seguía vivo sin clientes, pero con sus alertas activas. Eso habría duplicado las notificaciones. Ahora el nombre se pide sin permitir que otro lo reemplace ni reemplazando a nadie, así que un segundo daemon sale con el error "name already taken".

## Consecuencias

- El paquete instala el esquema en `/usr/share/glib-2.0/schemas/`; el trigger de GLib lo compila. `scripts/dev-install.sh` lo instala en `~/.local/share/glib-2.0/schemas/`.
- Se comprobó en el equipo de referencia:
  - El botón abrió el diálogo de polkit.
  - Tras la contraseña empezó la prueba, que la app mostró en curso.
  - Las alertas y la frecuencia se guardaron en sus archivos.
- La `AlertRuleInfo` del contrato D-Bus pasa de 7 a 9 campos. No hay versiones publicadas que mantener.

## Alternativas descartadas

- **Que la app llame a UDisks2 directamente:** rompería la regla de que los clientes solo hablan con el daemon, y la app tendría que repetir la búsqueda del disco.
- **Ejecutar `smartctl -t short` con `pkexec`:** sería lanzar un proceso con privilegios para algo que UDisks2 ya ofrece por D-Bus con su propia política de polkit.
- **Guardar los ajustes de la app en un archivo TOML propio:** GSettings es lo estándar en GNOME, y deja cambiar los ajustes con `gsettings` o dconf-editor.
