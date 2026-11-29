# 0007 — Modo batería y exportación del historial

**Estado:** Aceptada · 2026-11-27

## Contexto

La Fase 7b agrega dos cosas:

- **Modo batería:** con la laptop desconectada de la corriente, cada despertar del procesador cuenta. Ya en la Fase 1 quedó pendiente "subir de nivel con batería".
- **Exportación del historial:** el historial vive solo en la RAM del daemon (ADR 0004), con 600 muestras por métrica, y no hay forma de sacarlo para analizarlo.

## Decisión

### Modo batería en el daemon

- El daemon sigue la propiedad `OnBattery` de UPower por su señal de cambio, sin consultas periódicas.
- Mientras el equipo funciona con batería y el modo está activado, el planificador **multiplica por 2 todos los intervalos**: las lecturas y los envíos a los clientes. La barra pasa de 1 s a 2 s, la app de 0,5 s a 1 s y las alertas de 10 s a 20 s. Los mínimos de cada nivel se siguen respetando.
- El cambio se aplica desde la siguiente lectura de cada fuente, sin reiniciar suscripciones.
- Sin UPower, el daemon supone que está conectado a la corriente.

Se aplica en el daemon y no en cada cliente porque así cubre a todos (barra, app, CLI y alertas) con una sola regla y sin duplicar lógica. Se eligió un multiplicador único en lugar de mínimos por nivel: así la barra también gasta menos, ya que los mínimos de los niveles rápidos (250 ms a 1 s) no la afectaban.

El modo está activado por defecto. Se desactiva con `SetBatterySaver(false)` (`hwpulse power --saver off`), y la elección se guarda en `$XDG_CONFIG_HOME/hwpulse/daemon.toml`, que solo se escribe al cambiarla, igual que los ajustes del ADR 0006.

**Contrato D-Bus:** `GetPowerState() → (bb)` (con batería, modo activado), `SetBatterySaver(b)` y la señal `PowerChanged()`. La app muestra en el subtítulo de cada página "Con batería: se actualiza cada 1 s".

### Exportación en los clientes

- El formato vive en `hwpulse-core::export`: texto puro sin E/S, compartido por la CLI y la app.
- **CSV:** una fila por muestra, ordenada por tiempo, con `time,timestamp_ms,metric,label,unit,value` y la hora en UTC (ISO 8601).
- **JSON:** `{"metrics": [{"id", "label", "unit", "samples": [[timestamp_ms, valor]]}]}`.
- **CLI:** `hwpulse export [patrones] [--seconds N] [--format csv|json] [--output archivo]`.
- **App:** botón "Exportar historial" en el encabezado de cada página. Exporta las métricas numéricas de esa página de los últimos 10 minutos, en CSV, o en JSON si el nombre del archivo termina en `.json`.
- El daemon no cambia: los clientes usan `GetHistory`, que ya existía.

## Consecuencias

- **Medido en el equipo de referencia con la barra activa:** conectado a la corriente, 0,033 % de CPU y 6,3 despertares/s; con batería, 0,033 % y **3,8 despertares/s**. La CPU media no baja porque ya era mínima; lo que se reduce son las veces que el procesador sale de reposo.
- Solo se puede exportar lo que el daemon tiene en memoria: métricas leídas recientemente por algún cliente, como mucho 600 muestras (10 minutos a 1 s, 5 minutos a 0,5 s). Para registros largos haría falta un historial en disco, que se descarta por el ADR 0004.
- La hora del CSV va en UTC para que no sea ambigua; las hojas de cálculo la convierten sin problema.

## Alternativas descartadas

- **Que cada cliente alargue su propio intervalo con batería:** repetiría la lógica en GJS y en Rust, y no cubriría a la CLI ni a las alertas.
- **Seguir el perfil "Ahorro de energía" de power-profiles-daemon:** queda como posible mejora. El cambio de fuente de alimentación es la señal más directa y no depende de que el servicio esté instalado.
- **Exportar desde el daemon a un archivo:** el daemon escribiría en el disco del usuario a petición de cualquier cliente del bus de sesión. Es mejor que lo haga el cliente con su propio diálogo de archivo.
