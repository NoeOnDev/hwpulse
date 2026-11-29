# 0013 — El perfil "Ahorro de energía" también activa el modo batería

**Estado:** Aceptada · 2026-11-27 · Amplía el [ADR 0007](0007-battery-saver-and-export.md)

## Contexto

El modo batería del ADR 0007 duplica los intervalos de lectura y de envío solo cuando la laptop funciona con batería. GNOME ofrece además el perfil de energía "Ahorro de energía" (`power-saver`, de power-profiles-daemon). El usuario lo elige justo cuando quiere gastar menos, aunque esté conectado a la corriente, y GNOME lo activa también solo con poca batería. En ese perfil, un monitor que sigue leyendo a la máxima frecuencia va en contra de lo que el usuario ha pedido.

## Decisión

- El daemon sigue la propiedad `ActiveProfile` de power-profiles-daemon por su señal de cambio, sin consultas periódicas. Usa el nombre actual (`org.freedesktop.UPower.PowerProfiles`) y, si no existe, el antiguo (`net.hadess.PowerProfiles`).
- El modo batería se aplica cuando está activado y **o bien** el equipo funciona con batería **o bien** el perfil activo es `power-saver`. El efecto es el mismo: todos los intervalos ×2.
- `GetPowerState()` pasa a devolver `(bbb)`: con batería, modo activado y perfil "Ahorro de energía". Los clientes muestran el motivo: la app pone "Ahorro de energía: se actualiza cada 1 s" o "Con batería: …", y `hwpulse power` muestra el perfil.
- Sin power-profiles-daemon, el perfil se ignora.

## Consecuencias

- **Probado en el equipo de referencia** (power-profiles-daemon 0.21): con `powerprofilesctl set power-saver` la barra pasó a leerse cada 2 s y la app mostró el motivo; al volver a `performance` se recuperó 1 s.
- Los perfiles "Equilibrado" y "Rendimiento" no cambian nada.
- El interruptor "Modo batería" de las preferencias desactiva las dos causas a la vez.

## Alternativas descartadas

- **Un interruptor aparte para el perfil:** dos opciones para lo mismo. El usuario que no quiera ahorro desactiva el modo.
- **Leer aún menos en "Ahorro de energía" (×4):** sin un motivo medido; ×2 ya reduce los despertares casi a la mitad (ADR 0007).
