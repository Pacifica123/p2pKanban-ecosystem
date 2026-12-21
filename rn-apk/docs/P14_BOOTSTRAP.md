# P14 — bootstrap приватного Android toolchain

P14 превращает P1–P13 из библиотечного/архитектурного baseline в реально запускаемый acceptance-сборщик на `linux-x86_64`.

## Пользовательский контракт

Обычный первый запуск:

```bash
rn-apk bootstrap
```

После успеха создаются:

```text
$XDG_DATA_HOME/rn-apk/catalog.json
$XDG_DATA_HOME/rn-apk/trust-root.json
$XDG_CACHE_HOME/rn-apk/v1/objects/...
```

Node/JDK/Gradle/Android SDK не устанавливаются в `/usr`, `/opt` или пользовательский PATH. Они существуют только как private content-addressed objects/views `rn-apk`.

## Закреплённый acceptance-профиль

```text
platform       linux-x86_64
React Native   0.86.0
Expo SDK       57 acceptance profile
Node           22.23.1
npm            10.9.8
JDK            17.0.19
Gradle         9.3.1
compileSdk     36
Build Tools    36.0.0
NDK            27.1.12297006
CMake          3.22.1
```

Каждый upstream seed содержит точный URL, SHA-256, формат архива, лимит размера и allowlist redirect-host’ов. После скачивания архив проверяется до распаковки, а после распаковки строится полный inventory layer.

## Предварительно скачанные payload’ы

Сеть для отдельных upstream URL может быть недоступна, при этом браузер/другая сеть способна скачать тот же архив. Это штатный сценарий:

```bash
rn-apk bootstrap --artifact-dir /path/to/artifacts
```

Для каждого seed проверяются кандидаты:

```text
<artifact-dir>/<sha256>.archive
<artifact-dir>/<upstream-filename>
<artifact-dir>/<seed-id>.archive
```

Порядок доверия не меняется:

1. файл должен быть обычным доступным архивом;
2. размер не должен превышать seed ceiling;
3. SHA-256 обязан точно совпасть с закреплённым digest;
4. только после этого файл копируется во внутренний bootstrap cache и индексируется.

Пример для Gradle 9.3.1:

```bash
mkdir -p ~/rn-apk-bootstrap-artifacts
cp gradle-9.3.1-bin.zip ~/rn-apk-bootstrap-artifacts/
rn-apk bootstrap --artifact-dir ~/rn-apk-bootstrap-artifacts
```

Это не «доверие локальному файлу»: локальный файл является лишь транспортом для уже закреплённого artifact digest.

## Повторный запуск и recovery

Повторный `rn-apk bootstrap` проверяет signed catalog/trust root и наличие/inventory объектов ContentStore. Если всё цело, bootstrap возвращает `reused=true` и не скачивает payload заново.

Повреждённый объект store можно восстановить обычным bootstrap. Повреждённый или подменённый signed catalog не заменяется молча: требуется осознанный:

```bash
rn-apk bootstrap --force
```

Bootstrap защищён advisory exclusive lock от параллельной записи state.

## Gradle Wrapper

Проектный `distributionUrl` используется как точный факт о версии Wrapper, но runtime compat/probe не запускает проектный `bin/gradle` и не скачивает Wrapper distribution. Gradle запускается напрямую через private JDK и JAR’ы проверенного catalog layer.

Для Gradle 9.3.1 закреплены отдельно distribution digest и SHA-256 trusted Wrapper JAR. Буквальное равенство `services.gradle.org` и `downloads.gradle.org` не является security boundary.

## Android SDK license overlay

Toolchain view immutable. Пользовательское принятие Android licenses — mutable state и хранится отдельно:

```text
$XDG_DATA_HOME/rn-apk/android-sdk-licenses/
```

Импорт уже принятых license-файлов:

```bash
rn-apk capsule license import-android \
  --from /path/to/android-sdk/licenses
```

Команда принимает только допустимые обычные license-файлы, инвалидирует derived views и при следующем resolve добавляет объявленный symlink:

```text
android-sdk/licenses -> $XDG_DATA_HOME/rn-apk/android-sdk-licenses
```

`.knownPackages`, `cmdline-tools` и другие следы внешнего `sdkmanager` не переносятся в immutable view.

## Acceptance на Kanban

Для materialized Expo/RN проекта:

```bash
rn-apk doctor /path/to/project --json
rn-apk plan /path/to/project --probe --output build-plan.json

rn-apk build /path/to/project \
  --engine compat \
  --variant release \
  --abi arm64-v8a \
  --network build \
  --sandbox standard \
  --signing dev \
  --stop-after probe \
  --output ./dist/rn-apk
```

`doctor` может возвращать `ok=false`, если compileSdk/minSdk/targetSdk/AGP не определяются статически. Это ожидаемо до trusted Gradle probe.

После успешного probe убрать `--stop-after probe` и получить APK.

## Trust boundary

P14 local bootstrap trust предназначен для acceptance/development host. Production release catalog и release keys остаются отдельным reviewed input. Локальный bootstrap signing key не должен автоматически становиться организационным release trust root.
