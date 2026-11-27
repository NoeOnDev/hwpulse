# 0002 — D-Bus con modelo de suscripción entre procesos

**Estado:** Aceptada · 2026-11-27

## Contexto

La extensión (JavaScript dentro de GNOME Shell), la app (Rust) y la CLI necesitan los mismos datos. Si cada una leyera el hardware por su cuenta, se duplicaría el trabajo y se despertarían los dispositivos varias veces.

## Decisión

- Un único daemon (`hwpulsed`) lee el hardware y lo sirve por el **bus de sesión** bajo `dev.hwpulse.Daemon`.
- Los clientes **se suscriben** a las métricas que muestran (`Subscribe(métricas, intervalo)`) y reciben **una señal `Sample` por ciclo** dirigida solo a ellos.
- El daemon **solo lee lo que tiene suscriptores**. Si un cliente desaparece del bus, sus suscripciones se cancelan solas.
- La implementación usa `zbus` (Rust puro, sin `libdbus`). La extensión usa `Gio.DBusProxy`, nativo en GJS.

## Alternativas descartadas

- **Socket propio con JSON o WebSocket:** habría que reinventar descubrimiento, activación y control de acceso, que D-Bus ya resuelve, y GJS no tiene cliente nativo.
- **Una propiedad D-Bus por métrica:** cientos de mensajes por segundo en lugar de uno por ciclo.

## Consecuencias

- El coste de lectura no crece con el número de clientes.
- El contrato D-Bus vive solo en `hwpulse-proto`, y la extensión debe replicar sus nombres.
