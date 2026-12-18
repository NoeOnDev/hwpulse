# Registro de decisiones de arquitectura (ADR)

Cada decisión importante se documenta en un archivo numerado con su contexto, la decisión y sus consecuencias. Una decisión no se edita: si cambia, se escribe un ADR nuevo que la reemplaza y se marca el anterior como "Reemplazada".

| # | Decisión | Estado |
|---|---|---|
| [0001](0001-rust-gtk4.md) | Rust para los procesos y GTK4 + libadwaita para la app | Aceptada |
| [0002](0002-dbus-subscriptions.md) | D-Bus con modelo de suscripción entre procesos | Aceptada; nombres cambiados por la 0027 |
| [0003](0003-privilege-model.md) | Modelo de privilegios: UDisks2 y un servicio de sistema mínimo | Aceptada; matizada por la 0024, la 0027 y la 0033 |
| [0004](0004-performance-rules.md) | Reglas de rendimiento para no perjudicar al hardware | Aceptada; matizada por la 0006 |
| [0005](0005-license.md) | Licencia GPL-3.0-or-later | Aceptada |
| [0006](0006-alerts.md) | Alertas en el daemon y archivos que se conservan entre sesiones | Aceptada; matizada por la 0033 |
| [0007](0007-battery-saver-and-export.md) | Modo batería y exportación del historial | Aceptada |
| [0008](0008-preferences-and-self-test.md) | Preferencias de la app y autoprueba SMART | Aceptada; nombres cambiados por la 0027; autoprueba quitada por la 0033 |
| [0009](0009-second-vendor-amd.md) | Segundo fabricante: AMD, con ids comunes y fixtures sintéticas | Aceptada |
| [0010](0010-logitech-receivers.md) | Periféricos Logitech tras receptores USB | Reemplazada por la 0033 |
| [0011](0011-peripheral-settings.md) | Cambiar ajustes de los periféricos Logitech | Reemplazada por la 0033 |
| [0012](0012-processes.md) | Vista de procesos y E/S de los procesos del sistema | Reemplazada por la 0024 |
| [0013](0013-power-saver-profile.md) | El perfil "Ahorro de energía" también activa el modo batería | Aceptada |
| [0014](0014-ui-coherence.md) | Coherencia de la interfaz: colores de aviso, gráficas lentas y procesos | Aceptada; matizada por la 0024 |
| [0015](0015-chart-design.md) | Diseño de las gráficas de la app | Aceptada |
| [0016](0016-process-applications.md) | A qué aplicación pertenece cada proceso | Reemplazada por la 0024 |
| [0017](0017-panel-that-fits.md) | La barra que cabe, el menú en columnas y el selector de métricas | Aceptada |
| [0018](0018-display-mode-from-compositor.md) | La resolución en uso se pregunta al compositor | Reemplazada por la 0033 |
| [0019](0019-hardware-left-alone.md) | Dejar en paz al hardware: suspensión, sensores, SSD y periféricos | Aceptada |
| [0020](0020-no-reads-nobody-needs.md) | Ninguna lectura que nadie necesite | Aceptada |
| [0021](0021-correct-behaviour.md) | Errores de comportamiento: arranque con la sesión, alertas, valores actuales y dispositivos que llegan después | Aceptada; matizada por la 0026 |
| [0022](0022-fine-performance.md) | Rendimiento fino: sin copias por ciclo, una conexión al bus del sistema y procesos más baratos | Aceptada; matizada por la 0024 |
| [0023](0023-minor-hardening.md) | Mejoras menores: límites por cliente, menos registro, menos permisos y el acceso a los periféricos | Aceptada; matizada por la 0024 |
| [0024](0024-gpu-processes-only.md) | Sin vista de procesos: solo los procesos de la GPU | Aceptada |
| [0025](0025-menu-rows.md) | Menú de la barra configurable | Aceptada |
| [0026](0026-hotplugged-devices.md) | Discos, sensores y GPU conectados en caliente | Aceptada; matizada por la 0033 |
| [0027](0027-identifiers.md) | Identificadores bajo `io.github.NoeOnDev` | Aceptada |
| [0028](0028-packages.md) | Un paquete por componente y versiones publicadas | Aceptada; matizada por la 0033 |
| [0029](0029-translations.md) | Textos en inglés en el código y traducciones aparte | Aceptada |
| [0030](0030-shell-versions.md) | La extensión admite GNOME Shell 46 a 50 | Aceptada |
| [0031](0031-final-review.md) | Revisión final antes de publicar: valores que no son actuales, daemon ausente y retoques de la interfaz | Aceptada |
| [0032](0032-apt-repository.md) | Repositorio APT propio en GitHub Pages | Aceptada |
| [0033](0033-back-to-the-core.md) | De vuelta al núcleo: solo lo que se mira para saber cómo va el equipo | Aceptada |
