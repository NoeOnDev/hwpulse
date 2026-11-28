# Iconos de herramientas de la lista de procesos

Los iconos `hwpulse-tool-*-symbolic.svg` de `hicolor/scalable/status/` identifican en la página Procesos a herramientas de línea de órdenes que no tienen aplicación instalada ([ADR 0016](../../../docs/adr/0016-process-applications.md)). **No son parte del diseño de HwPulse**: son logos de proyectos de terceros, usados solo para nombrar a su proyecto.

## Origen

El trazado de cada icono viene sin cambios de [Simple Icons](https://github.com/simple-icons/simple-icons) 16.38.1 (`icons/<nombre>.svg`). Aquí solo se añade el tamaño de 16 px y el color de los iconos simbólicos, que el tema sustituye. La colección de Simple Icons es CC0-1.0, pero eso **no** alcanza a cada logo: su licencia, cuando Simple Icons la declara, es la de la tabla.

| Icono | Logo de | Archivo de Simple Icons | Licencia declarada | Normas de la marca |
|---|---|---|---|---|
| `hwpulse-tool-python` | Python | `python.svg` | Sin declarar | <https://www.python.org/community/logos/> |
| `hwpulse-tool-php` | PHP | `php.svg` | CC-BY-SA-4.0 | <https://php.net/download-logos.php> |
| `hwpulse-tool-node` | Node.js | `nodedotjs.svg` | Sin declarar | <https://nodejs.org/en/about/branding> |
| `hwpulse-tool-go` | Go | `go.svg` | Sin declarar | <https://blog.golang.org/go-brand> |
| `hwpulse-tool-java` | OpenJDK (Duke) | `openjdk.svg` | BSD-3-Clause | — |
| `hwpulse-tool-rust` | Rust | `rust.svg` | CC-BY-SA-4.0 | <https://www.rust-lang.org/policies/media-guide> |
| `hwpulse-tool-docker` | Docker | `docker.svg` | Sin declarar | <https://www.docker.com/company/newsroom/media-resources> |
| `hwpulse-tool-mysql` | MySQL | `mysql.svg` | Sin declarar | <https://www.mysql.com/about/legal/logos.html> |
| `hwpulse-tool-mariadb` | MariaDB | `mariadb.svg` | Sin declarar | <https://mariadb.com/about-us/logos/> |
| `hwpulse-tool-postgresql` | PostgreSQL | `postgresql.svg` | Sin declarar | <https://www.postgresql.org/about/policies/trademarks/> |
| `hwpulse-tool-ffmpeg` | FFmpeg | `ffmpeg.svg` | Sin declarar | — |

"Sin declarar" significa que Simple Icons no registra una licencia para ese logo, no que sea libre: sus condiciones son las que publique su dueño.

## Marcas

Todos los nombres y logos son marcas de sus respectivos dueños. HwPulse no está afiliado a ninguno de esos proyectos ni cuenta con su respaldo; los logos se muestran junto al proceso de cada herramienta para identificarla.

## Quitar o cambiar un icono

Cada icono es independiente. Para retirar uno basta borrar su archivo: la app comprueba que el icono existe y, si no, muestra el genérico. Para que deje de buscarse, se quita su línea de `tool_icon` en `src/processes.rs`.
