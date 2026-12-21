# rn-apk P15 • сборка Kanban Android

База: rn-apk P14 `6258877`; приложение: Kanban Android `52ed070` (Expo 57, React Native 0.86.0). Linux x86_64, обычный пользователь, без sudo. Распакуйте приложение отдельно; нужен каталог с package-lock.json и android/. Не запускайте npm install в исходниках. Устанавливать системные Node, Gradle, JDK, SDK, NDK и Android Studio не требуется. Для чистого прогона с исходниками предусмотрите 25 ГиБ свободного места и желательно от 10 ГиБ оперативной памяти.

## 1. Инструмент

Используйте чистую базу P14. В настроенном workspace rnapk поместите `rn-apk-p15-kanban-devctl.zip` в patches/ как единственный новый патч, проверьте `devctl plan` и примените `devctl start --no-push`. При запуске через Python: `python3 devctl.py start --no-push`. Этот режим делает локальный commit; без флага devctl обычно делает и push. Внутри ZIP — manifest.json и полные заменяемые файлы files/, без чужих ключей и каталогов сборки.

Для сборки инструмента нужны [Rust через rustup](https://rustup.rs/) 1.97.1, rustfmt, clippy, системный C/C++ toolchain с линкером, Bash, jq, ripgrep, curl, coreutils и стандартные Linux CA. Для devctl — Git и Python. Rust и crates при первом запуске скачиваются с static.rust-lang.org, index.crates.io и static.crates.io (если не задан локальный источник). Из корня пропатченного rn-apk в UserTestSpace:

```bash
rustup toolchain install 1.97.1 --profile minimal --component rustfmt --component clippy
cargo build --locked --release
bin="${CARGO_TARGET_DIR:-$PWD/target}/release/rn-apk"
"$bin" --version
```

## 2. Загрузки bootstrap

Достаточно команды `"$bin" bootstrap`, если доступ ко всем источникам прямой. Для переноса или проверки файлов заранее используйте команды ниже **вместо** неё. Проверяйте условия лицензий поставщиков. Для изоляции от P14 можно задать новые приватные XDG-каталоги перед первым запуском. Сохраняйте XDG_DATA_HOME между сборками: там локальные ключи и идентификаторы. Не заменяйте чужой trust root через --force.

```bash
export XDG_CACHE_HOME="$HOME/.cache/rn-apk-p15"
export XDG_DATA_HOME="$HOME/.local/share/rn-apk-p15"
export XDG_CONFIG_HOME="$HOME/.config/rn-apk-p15"
archives="$HOME/rn-apk-p15-archives"
bash scripts/fetch-p15.sh "$archives"
"$bin" bootstrap --artifact-dir "$archives" --json
```

Восемь файлов, 1239301604 байт. Если качаете вручную, сохраняйте указанные имена. npm 10.9.8 берётся из Node; Gradle probe встроен. Итого 10 слоёв. Уже загруженные файлы скрипт не заменяет: неверная сумма останавливает запуск.

| Файл и URL | Байт | SHA-256 |
|---|---:|---|
| [node-v22.23.1-linux-x64.tar.xz](https://nodejs.org/dist/v22.23.1/node-v22.23.1-linux-x64.tar.xz) | 31068444 | `9749e988f437343b7fa832c69ded82a312e41a03116d766797ac14f6f9eee578` |
| [OpenJDK17U-jdk_x64_linux_hotspot_17.0.19_10.tar.gz](https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.19%2B10/OpenJDK17U-jdk_x64_linux_hotspot_17.0.19_10.tar.gz) | 193335385 | `d8afc263758141a66e0e3aafc321e783f7016696f4eaea067d340a269037d331` |
| [gradle-9.3.1-bin.zip](https://downloads.gradle.org/distributions/gradle-9.3.1-bin.zip) | 137037885 | `b266d5ff6b90eada6dc3b20cb090e3731302e553a27c5d3e4df1f0d76beaff06` |
| [platform-36_r02.zip](https://dl.google.com/android/repository/platform-36_r02.zip) | 65878410 | `37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e` |
| [build-tools_r35_linux.zip](https://dl.google.com/android/repository/build-tools_r35_linux.zip) | 61958799 | `bd3a4966912eb8b30ed0d00b0cda6b6543b949d5ffe00bea54c04c81e1561d88` |
| [build-tools_r36_linux.zip](https://dl.google.com/android/repository/build-tools_r36_linux.zip) | 63737259 | `5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b` |
| [android-ndk-r27b-linux.zip](https://dl.google.com/android/repository/android-ndk-r27b-linux.zip) | 663976775 | `33e16af1a6bbabe12cad54b2117085c07eab7e4fa67cdd831805f0e94fd826c1` |
| [cmake-3.22.1-linux.zip](https://dl.google.com/android/repository/cmake-3.22.1-linux.zip) | 22308647 | `9196644852a978012caf7a4067ba1898debf6cc204c3341562771e31080d6869` |

## 3. Сеть и сертификаты

Архивы выше **не** содержат npm- и Maven-зависимостей Kanban. Первой сборке нужны HTTPS-доступ к registry.npmjs.org, plugins.gradle.org, plugins-artifacts.gradle.org, repo.maven.apache.org, dl.google.com и адресам, на которые ведут редиректы и lockfile. Без прокси не задавайте переменные ниже. В изолированных дочерних процессах rn-apk обычный пользовательский env не наследуется автоматически.

```bash
# Только если используется HTTP-прокси. URL без логина/пароля.
export RN_APK_HTTP_PROXY="$HTTP_PROXY" RN_APK_HTTPS_PROXY="$HTTPS_PROXY"
export RN_APK_NO_PROXY="${NO_PROXY:-localhost,127.0.0.1}"
# Только если нужен свой доверенный CA:
export RN_APK_CA_FILE=/absolute/path/ca-bundle.pem
export RN_APK_JAVA_TRUST_STORE=/absolute/path/public-ca.jks
```

Для Node/npm нужен PEM. Для Java используйте JKS **только с публичными доверенными CA**, читаемый без пароля; он заменяет набор корней JVM. Чтобы создать его, импортируйте каждый проверенный корень отдельным alias через приватный keytool (см. путь к JDK ниже): `"$jdk/bin/keytool" -importcert -storetype JKS -keystore public-ca.jks -alias proxy-ca -file root.pem`. Подтвердите отпечаток у администратора. Пароль целостности задаётся при создании JKS, но не передаётся Gradle. Не экспортируйте RN_APK_JAVA_TRUST_STORE_PASSWORD: опции JVM попадают в логи. Не отключайте проверку TLS. Сеть cargo/curl настраивается отдельно, средствами этих утилит.

## 4. Полная сборка

В том же Bash, после bootstrap. В режиме standard исполняется код проекта и зависимостей: используйте доверенные исходники и отдельное рабочее окружение. Укажите абсолютный путь к распакованному проекту. Не кладите output внутрь исходников.

```bash
project=/absolute/path/to/kanban_android
"$bin" build "$project" --engine compat --variant release \
  --abi arm64-v8a --network build --sandbox standard \
  --signing dev --output "$HOME/kanban-dist" --json-events
```

Альтернатива с диагностикой из UserTestSpace: `bash scripts/usertest-acceptance.sh --project "$project" --bootstrap-artifacts "$archives" --full-build`. Без --full-build скрипт останавливается после probe. При необходимости импортируйте уже принятые Android-лицензии через --licenses-from. На машине с большим числом CPU и ограниченной RAM можно задать доступные ядра через taskset (в контрольной среде — `taskset -c 0-5` перед командой build).

## 5. Проверка опубликованного файла

```bash
objects="${XDG_CACHE_HOME:-$HOME/.cache}/rn-apk/v1/objects/sha256"
jdk="$objects/d8/d8afc263758141a66e0e3aafc321e783f7016696f4eaea067d340a269037d331/payload/jdk-17.0.19+10"
bt="$objects/5d/5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b/payload/android-16"
apk=/absolute/path/to/published.apk
"$bin" verify "$apk" --java "$jdk/bin/java" --apksigner "$bt/apksigner" --zipalign "$bt/zipalign" --json
"$bt/aapt2" dump badging "$apk"
sha256sum "$apk"
```

Ожидаются опубликованный .apk, build-report.json и provenance.json с согласованным SHA-256. Пакет dev.p2pkanban.mobile, versionCode 10, versionName 1.0.0. Release — вариант сборки, а dev — локальная тестовая подпись. При новом XDG_DATA_HOME меняется ключ: такой APK нельзя поставить как обновление поверх сборки с другой подписью. Для распространения используйте свою постоянную release-identity. Секреты и keystore не входят в патч.
