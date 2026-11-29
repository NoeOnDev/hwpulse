# 0027 — Identificadores bajo `io.github.NoeOnDev`

**Estado:** Aceptada · 2026-11-29 · Cambia los nombres que fijaron el [ADR 0002](0002-dbus-subscriptions.md) (bus), el [ADR 0003](0003-privilege-model.md) (servicio con privilegios) y el [ADR 0008](0008-preferences-and-self-test.md) (ajustes de la app)

## Contexto

Los identificadores del proyecto salían del dominio `hwpulse.dev`: los nombres del bus (`dev.hwpulse.Daemon`, `dev.hwpulse.Privileged`), el id de la app y de sus ajustes (`dev.hwpulse.HwPulse`) y el de la extensión (`hwpulse@hwpulse.dev`).

Ese dominio no es del proyecto. Un identificador con DNS inverso dice "quien controla este dominio publica esto", y con un dominio ajeno:

- quien lo registre podría publicar algo con los mismos nombres;
- Flathub no acepta la app, porque verifica el dominio del id;
- cambiarlo después de publicar rompe a quien ya instaló: se pierden los ajustes de la app, la extensión queda desactivada (su id es otro) y los clientes viejos no encuentran al daemon nuevo.

Todavía no hay ninguna versión publicada, así que cambiarlo ahora no le cuesta a nadie.

## Decisión

Todo pasa al espacio de nombres del repositorio en GitHub, que sí es del proyecto:

| Qué | Antes | Ahora |
|---|---|---|
| Bus del daemon | `dev.hwpulse.Daemon` | `io.github.NoeOnDev.HwPulse.Daemon` |
| Interfaz del daemon | `dev.hwpulse.Daemon1` | `io.github.NoeOnDev.HwPulse.Daemon1` |
| Ruta del daemon | `/dev/hwpulse/Daemon` | `/io/github/NoeOnDev/HwPulse/Daemon` |
| Bus del servicio con privilegios | `dev.hwpulse.Privileged` | `io.github.NoeOnDev.HwPulse.Privileged` |
| Interfaz del servicio | `dev.hwpulse.Privileged1` | `io.github.NoeOnDev.HwPulse.Privileged1` |
| App, su `.desktop` y sus ajustes | `dev.hwpulse.HwPulse` | `io.github.NoeOnDev.HwPulse` |
| Extensión | `hwpulse@hwpulse.dev` | `hwpulse@noeondev.github.io` |

No cambian los nombres que no dependen de un dominio: los binarios (`hwpulsed`, `hwpulse`, `hwpulse-app`, `hwpulse-privd`), las unidades de systemd, el usuario de sistema `hwpulse`, la carpeta `~/.config/hwpulse` y el esquema de la extensión (`org.gnome.shell.extensions.hwpulse`, el espacio que usan las extensiones).

Los ADR anteriores conservan los nombres viejos: cuentan la decisión de su momento.

## Consecuencias

- La app puede enviarse a Flathub con su id actual.
- En el equipo de desarrollo, que tenía el paquete anterior: la frecuencia de actualización de la app vuelve a su valor por defecto y la extensión se activa de nuevo con `gnome-extensions enable hwpulse@noeondev.github.io`. Las alertas y sus umbrales se conservan.
- Si el repositorio cambia de dueño o de nombre, los identificadores **no** se cambian: desde la primera versión publicada son parte del contrato con quien instaló.

## Alternativas descartadas

- **Registrar `hwpulse.dev`:** un costo anual y una renovación que, si se olvida, deja los identificadores en manos de otro.
- **`org.gnome.*` o `org.freedesktop.*`:** espacios de proyectos de los que HwPulse no forma parte.
- **Aceptar los dos nombres durante un tiempo:** solo tiene sentido con usuarios que migrar, y no los hay.
