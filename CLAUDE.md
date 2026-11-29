# HwPulse

Monitor de hardware en Rust: daemon de usuario + servicio de sistema mínimo + app GTK4/libadwaita + extensión GNOME Shell 46 a 50 (GJS). Plan en `docs/PLAN.md`, arquitectura en `docs/ARCHITECTURE.md`, decisiones en `docs/adr/`.

## Comandos

- Verificación completa (obligatoria antes de dar algo por terminado): `scripts/check.sh`
- Lints: `cargo lint` · Pruebas: `cargo t` · App: `cargo run -p hwpulse-app`
- Capturar fixtures del equipo: `scripts/capture-fixtures.sh`
- Instalar para el usuario (sin sudo): `scripts/dev-install.sh` · Medir consumo: `scripts/measure.sh 60 'cpu.*'`
- Probar la extensión en un GNOME Shell anidado y aislado: `scripts/nested-shell.sh [--size 1280x400] [--sysroot fixtures/<equipo>]`
- Probar el daemon contra fixtures: `cargo run -p hwpulsed -- --sysroot fixtures/<equipo>`
- Paquetes: `scripts/build-deb.sh` (seis `.deb`, uno por componente; necesita `dpkg-dev` y `gettext`) · Extensión sola: `scripts/pack-extension.sh` · Repositorio APT (lo publica el flujo `apt-repo`): `scripts/build-apt-repo.sh <carpeta de .deb>`
- El único `unsafe` permitido es `perf_event_open` en `hwpulse-privd/src/pmu.rs`

## Reglas que no se rompen

- Respetar las dependencias entre crates de `docs/ARCHITECTURE.md`: `hwpulse-core` sin I/O; clientes solo dependen de `core`, `proto` e `i18n`; `hwpulse-privd` no depende de `hwpulse-providers`.
- Reglas de rendimiento de `docs/adr/0004-performance-rules.md`: nunca lanzar procesos para leer datos, no despertar dispositivos en reposo, leer solo lo suscrito, sin escrituras al SSD.
- Sin `unwrap`/`expect`/`panic` fuera de pruebas; `unsafe` solo con comentario `// SAFETY:`.
- Identificadores, comentarios y logs en inglés; documentación en español de México. La excepción es el README: `README.md` va en inglés y `README.es.md` en español, y se cambian juntos.
- Textos de la interfaz en inglés en el código, con `hwpulse_i18n::tr` y compañía (primer argumento siempre literal) o `_()` en la extensión; cada texto nuevo lleva su traducción al español de México en `crates/hwpulse-i18n/po/es.po` o `extension/po/es.po` (ADR 0029). Las pruebas fallan si falta o sobra alguna.
- API objetivo: GTK 4.14, libadwaita 1.5 y GNOME Shell 46 (Ubuntu 24.04 / Zorin OS 18) como mínimo; la extensión declara solo las versiones de GNOME probadas (46 a 50, ADR 0030).
- Para documentación de crates (`zbus`, `gtk4-rs`, `nvml-wrapper`, …) usar Context7 (`ctx7`).
- Una decisión de arquitectura nueva o un cambio de una existente se documenta como ADR nuevo.
