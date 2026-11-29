# 0005 — Licencia GPL-3.0-or-later

**Estado:** Aceptada · 2026-11-27

## Contexto

El proyecto se quiere publicar. Sus destinos naturales son extensions.gnome.org (la extensión) y repositorios de paquetes o Flathub (la app), y se integra con el ecosistema GNOME.

## Decisión

Todo el proyecto (crates de Rust, extensión, scripts y documentación) se publica bajo **GPL-3.0-or-later**. Cada archivo de código lleva el encabezado `SPDX-License-Identifier: GPL-3.0-or-later`.

## Motivos

- Es la licencia habitual de las apps de GNOME (la mayoría de GNOME Circle) y de muchas extensiones de extensions.gnome.org, que exige una licencia compatible con la GPL-2.0-or-later.
- Garantiza que las versiones modificadas que se distribuyan sigan siendo libres.
- Es compatible con las licencias de todas las dependencias previstas: MIT, Apache-2.0, BSD, ISC, Zlib, MPL-2.0 y Unicode-3.0.

## Alternativas descartadas

- **MIT o Apache-2.0:** más permisivas, pero permiten forks cerrados y son menos habituales en el ecosistema GNOME.
- **GPL-2.0-only:** incompatible con dependencias Apache-2.0.

## Consecuencias

- `deny.toml` solo admite dependencias con licencias compatibles con GPL-3.0-or-later.
- Si algún día se quiere que `hwpulse-core` o `hwpulse-proto` se usen en proyectos con otras licencias, habrá que relicenciarlos (por ejemplo, MIT OR Apache-2.0) con un ADR nuevo.
