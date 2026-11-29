# 0032 — Repositorio APT propio en GitHub Pages

**Estado:** Aceptada · 2026-11-29 · Completa el [ADR 0028](0028-packages.md) (cómo llegan los paquetes a quien los instala)

## Contexto

El ADR 0028 dejó seis paquetes adjuntos a cada versión publicada en GitHub. Instalarlos pedía bajar los archivos a mano y pasárselos a `apt` (`sudo apt install ./*.deb`). Eso tiene tres problemas para quien llega de fuera:

- `sudo apt install hwpulse` no funciona: `apt` solo conoce por nombre lo que está en un repositorio configurado.
- Quien quiere una sola parte tiene que saber que también debe bajar `hwpulse-daemon`: sin un repositorio, `apt` no tiene de dónde sacar esa dependencia.
- No hay actualizaciones: cada versión nueva se baja e instala otra vez a mano.

## Decisión

**HwPulse tiene su propio repositorio APT, estático y firmado, en GitHub Pages:** `https://noeondev.github.io/hwpulse`.

- **Lo arma `scripts/build-apt-repo.sh`** a partir de una carpeta de `.deb`: los copia a `pool/main/`, genera el índice de cada arquitectura con `apt-ftparchive`, escribe `Release` y lo firma (`InRelease` y `Release.gpg`). Junto al repositorio deja la llave pública (`hwpulse-archive-keyring.gpg`) y una página con las instrucciones (`packaging/apt/index.html`).
- **Lo publica el flujo `apt-repo`** cuando una versión se publica (no cuando se crea su borrador), y también a mano. Baja los `.deb` de la última versión publicada, arma el repositorio y lo despliega en Pages.
- **Una sola suite (`stable`), un componente (`main`) y solo la última versión.** `apt` no necesita más para instalar y actualizar; las versiones anteriores siguen en la página de versiones de GitHub.
- **Firmado con una llave dedicada**, Ed25519, sin frase de paso y sin caducidad, que no se usa para nada más. La parte secreta vive en el secreto `APT_SIGNING_KEY` de GitHub Actions y en el llavero de quien mantiene el proyecto. Su huella es `8FE2 3326 7E05 2175 98AC  B3E5 4DD0 C244 D1EC 49C9`.
- **Quien instala ata la llave a este repositorio** con `signed-by`: la guarda en `/etc/apt/keyrings/hwpulse.gpg` y la nombra en la línea `deb`. Así esa llave no vale para ningún otro repositorio del equipo.
- **Los paquetes no agregan el repositorio por su cuenta.** Instalar un `.deb` bajado a mano no deja una fuente APT nueva en el equipo: agregarla es una decisión de quien instala, y el README dice cómo.
- **Los `.deb` siguen adjuntos a cada versión**, para quien no quiera agregar un repositorio.

El flujo corre siempre desde la rama principal. Un evento de versión publicada corre sobre la etiqueta, y el entorno `github-pages` solo acepta despliegues de la rama principal; por eso, ante ese evento, el flujo solo se lanza a sí mismo sobre `main`.

## Consecuencias

- `sudo apt install hwpulse` instala todo, y `sudo apt install hwpulse-cli` (o `hwpulse-app`, o `gnome-shell-extension-hwpulse`) trae solo esa parte con su daemon. Las versiones nuevas llegan con las actualizaciones del sistema.
- **El servicio con privilegios llega por defecto.** `hwpulse-daemon` lo recomienda, y desde un repositorio `apt` instala lo recomendado. Para dejarlo fuera: `sudo apt install hwpulse-cli hwpulse-privd-`. Con los archivos sueltos no llegaba si no se bajaba.
- **La llave es lo que hay que cuidar.** Quien la tenga puede firmar paquetes que los equipos con el repositorio instalarían como root en su siguiente actualización. Si se pierde o se filtra, se crea otra y cada usuario tiene que volver a bajar la llave pública. Que no caduque evita una renovación que se puede olvidar, a cambio de no poner límite a una llave filtrada.
- **GitHub Pages no puede cambiar un paquete sin que se note:** la firma cubre el índice y el índice lleva las sumas de cada paquete.
- **Durante un despliegue `apt update` puede fallar.** Pages sirve los archivos desde una caché de unos minutos, y por un momento el índice y su firma pueden ser de versiones distintas. Se arregla repitiendo el comando.
- No se puede pedir una versión anterior desde el repositorio.
- Publicar una versión no cambia: el repositorio se actualiza solo al publicar el borrador.

**Probado** con los paquetes de la versión 0.1.0 y una llave de prueba, en contenedores limpios de Ubuntu 24.04 (apt 2.8) y Ubuntu 26.04 (apt 3.2):

- instalar solo `hwpulse-cli`, instalar `hwpulse` completo y purgar todo;
- `sudo apt install hwpulse-cli hwpulse-privd-` deja fuera el servicio con privilegios;
- un `InRelease` alterado después de firmar se rechaza (`BADSIG`).

## Alternativas descartadas

- **Un PPA de Launchpad:** compila desde un paquete fuente de Debian y sin red, lo que pide llevar las crates dentro del paquete (lo que el ADR 0028 ya dejó para cuando una distribución lo quiera empaquetar), y solo sirve a Ubuntu, serie por serie.
- **Una rama `gh-pages` con los `.deb`:** cada versión dejaría sus binarios para siempre en la historia de git.
- **Un servicio de terceros** (Cloudsmith, packagecloud): otra cuenta y otro intermediario entre el proyecto y quien instala.
- **Un índice que apunte a los archivos de la página de versiones:** `apt` pide rutas relativas al repositorio, y Pages no sabe redirigir.
- **Que el paquete instale la fuente APT y la llave**, como hacen algunos navegadores: cómodo, pero agrega un repositorio a quien solo quiso instalar un archivo.
- **Un repositorio sin firmar** (`trusted=yes`): `apt` instalaría como root lo que le sirviera cualquiera que pudiera ponerse en medio.
