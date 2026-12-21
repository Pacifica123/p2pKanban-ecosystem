# rn-apk

`rn-apk` — нативный Linux-сборщик APK для React Native/Android-проектов с приватным, закреплённым каталогом инструментов. Цель проекта: получить валидный подписанный `.apk`, не устанавливая на хост Node.js, JDK/JRE, Gradle, Android SDK, Android Studio, Docker или Podman.

Текущее состояние: **P1–P16**. Основной маршрут — `compat`; экспериментальный `shell` доступен только при точном совпадении подписанного HostPack.

[Быстрый старт P16](docs/P16_QUICKSTART.md) · [Восемь архивов и их SHA-256](docs/P15_DOWNLOADS.md)

Из каталога доверенного Android-проекта с материализованным android/ и lockfile:

```bash
rn-apk build . --bootstrap --network build --abi arm64-v8a --output "$HOME/kanban-dist"
```

Первая команда скачивает и проверяет инструменты, последующие переиспользуют их. Без `--bootstrap` установка не запускается. Не используйте sudo.

## Что уже реализовано

- безопасные typed paths, конфигурация, shell-free запуск процессов, отмена и redaction;
- immutable ContentStore, подписанные каталоги, trust root, lease/GC;
- статический анализ React Native-проекта и digest-bound Draft/Bootstrap/Final plans;
- frozen JS dependencies, source snapshot и Metro inventory;
- доверенный Gradle model probe для AGP 8;
- compat-сборка через приватные JDK/Gradle/Android SDK;
- нормализация APK/AAB, выбор split/universal output и bundletool fallback;
- dev/release/project signing, `zipalign`/`apksigner`, проверка сертификата и атомарная публикация;
- NDK/CMake, New Architecture и ABI coverage;
- npm/Yarn/pnpm workspaces;
- strict Linux sandbox, offline kit, HostPack/shell route;
- release trust rotation, SBOM, budgets, fault injection и build index;
- `rn-apk bootstrap` для первого профиля Expo 57 / React Native 0.86 на `linux-x86_64`;
- persistent Android SDK license overlay;
- UserTestSpace acceptance-runner для devctl.

## Быстрый старт для разработки

Rust нужен только для сборки самого `rn-apk`. Версия зафиксирована в `rust-toolchain.toml`.

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo build --release
```

В devctl эти проверки объединены в:

```bash
bash scripts/check.sh
```

## Bootstrap приватного toolchain

На `linux-x86_64`:

```bash
rn-apk bootstrap
```

P15 закрепляет профиль:

```text
Node          22.23.1
npm           10.9.8
JDK           17.0.19
Gradle        9.3.1
Android SDK   36
Build Tools   36.0.0 + 35.0.0
NDK           27.1.12297006
CMake         3.22.1
```

Архивы скачиваются в private XDG cache, проверяются по зафиксированному SHA-256, распаковываются в immutable ContentStore и попадают в локально подписанный catalog/trust root под `$XDG_DATA_HOME/rn-apk`.

Если отдельный upstream URL недоступен, архив можно скачать любым способом и передать штатно:

```bash
rn-apk bootstrap --artifact-dir /path/to/bootstrap-artifacts
```

В каталоге разрешены три имени для каждого payload:

```text
<upstream-filename>
<seed-id>.archive
<sha256>.archive
```

Файл всё равно принимается только после проверки закреплённого SHA-256 и лимита размера. Это не установка инструмента в систему.

## Сборка React Native-проекта

Проект должен иметь materialized `android/` и lockfile. Для npm рекомендуется точный `packageManager`, например:

```json
"packageManager": "npm@10.9.8"
```

Последовательность:

```bash
rn-apk doctor /path/to/project --json

rn-apk plan /path/to/project \
  --probe \
  --output build-plan.json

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

После успешного probe убрать `--stop-after probe`:

```bash
rn-apk build /path/to/project \
  --engine compat \
  --variant release \
  --abi arm64-v8a \
  --network build \
  --sandbox standard \
  --signing dev \
  --output ./dist/rn-apk
```

Результат публикуется атомарно:

```text
dist/rn-apk/<build-id>/
├── <project>-<variant>-<abi-or-universal>-signed.apk
├── build-report.json
└── provenance.json
```

## Android licenses

License state хранится отдельно от immutable toolchain:

```text
$XDG_DATA_HOME/rn-apk/android-sdk-licenses/
```

Если лицензии были приняты внешним `sdkmanager`, импортировать их можно так:

```bash
rn-apk capsule license import-android \
  --from /path/to/android-sdk/licenses
```

После импорта derived views инвалидируются и пересоздаются с объявленным `android-sdk/licenses` overlay. Не копируйте `.knownPackages` или `cmdline-tools` в synthetic view вручную.

## UserTestSpace / devctl

После успешного `devctl start` свежий snapshot можно использовать как disposable acceptance-lab:

```bash
cd UserTestSpace/<latest>/project

./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project
```

Скрипт сам собирает release `rn-apk`, выполняет bootstrap, `doctor`, `plan --probe` и реальный Gradle probe. Для полного APK:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --full-build
```

Если Gradle ZIP или другой bootstrap payload уже скачан вручную:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --bootstrap-artifacts /path/to/downloads
```

Скрипт Bash-specific, но при явном запуске через `zsh script.sh` автоматически перезапускается под Bash. **Не запускайте acceptance через `sudo`**: root меняет HOME/XDG state и создаёт отдельный cache, catalog, licenses и signing identity.

Cargo build-cache между UserTestSpace snapshot’ами переиспользуется через `$XDG_CACHE_HOME/rn-apk/devctl-cargo-target`, поэтому новый snapshot не компилирует весь dependency graph с нуля. Путь можно переопределить `RN_APK_ACCEPTANCE_TARGET_DIR`.

Подробнее: [`docs/USERTEST_ACCEPTANCE.md`](docs/USERTEST_ACCEPTANCE.md).

## Shell engine

`shell` выбирается только при полном совпадении signed HostPack: RN version, runtime ABI, architecture, JS engine/bytecode ABI, SDK, ABI и capabilities.

```bash
rn-apk build /path/to/project \
  --engine shell \
  --host-pack rn-0.76.1-hermes-legacy-r1 \
  --runtime-abi-sha256 <sha256> \
  --hermes-bytecode-abi hbc-96 \
  --application-id com.example.application \
  --catalog signed-catalog.json \
  --trust-root trust-root.json
```

При успешном shell-plan в FinalPlan нет Gradle/JDK/NDK/CMake layers.

## Подпись release APK

```bash
export RN_APK_IMPORT_PASSWORD='...'

rn-apk key import my-release \
  --keystore release.p12 \
  --store-type pkcs12 \
  --alias release \
  --password-env RN_APK_IMPORT_PASSWORD

unset RN_APK_IMPORT_PASSWORD
```

Затем:

```bash
rn-apk build /path/to/project \
  --signing release \
  --identity my-release \
  --expect-cert-sha256 <certificate-sha256>
```

`--signing project` не переподписывает APK: существующая подпись только проверяется.

## Offline/strict

```bash
rn-apk kit create \
  --from-plan build-plan.json \
  --catalog signed-catalog.json \
  --trust-root trust-root.json \
  --output project.rnkit

rn-apk kit import project.rnkit --trust-root trust-root.json
rn-apk build /path/to/project --offline --sandbox strict ...
```

`strict` не деградирует молча до `standard`: если kernel primitive недоступен, сборка завершается стабильной ошибкой.

## Release-операции

```bash
rn-apk explain <build-id> --json
rn-apk release verify --manifest launcher-release.json --trust-root launcher-trust.json --json
rn-apk release rotate-catalog-trust --current trust-root.json --rotation signed-rotation.json --output trust-root-next.json
rn-apk release sbom --cargo-lock Cargo.lock --from-plan build-plan.json --catalog signed-catalog.json --trust-root trust-root.json --output rn-apk.spdx.json
rn-apk release check --budgets budgets.json --measurements measurements.json
```

Private release/catalog signing keys намеренно не находятся в репозитории.

## Документация

- [`docs/P1-P5_IMPLEMENTATION.md`](docs/P1-P5_IMPLEMENTATION.md) — базовые primitives, store, analyzer, toolchain и Metro.
- [`docs/P6-P10_IMPLEMENTATION.md`](docs/P6-P10_IMPLEMENTATION.md) — Gradle probe, compat, signing, native/splits/workspaces.
- [`docs/P11-P13_IMPLEMENTATION.md`](docs/P11-P13_IMPLEMENTATION.md) — strict sandbox, offline kit, shell engine, release hardening.
- [`docs/P14_BOOTSTRAP.md`](docs/P14_BOOTSTRAP.md) — bootstrap, local artifacts, licenses и acceptance-профиль.
- [`docs/USERTEST_ACCEPTANCE.md`](docs/USERTEST_ACCEPTANCE.md) — автоматизация реального acceptance через UserTestSpace.
- [`docs/OPERATIONS.md`](docs/OPERATIONS.md) — эксплуатация и восстановление.
- [`docs/CATALOG_FORMAT.md`](docs/CATALOG_FORMAT.md) — catalog/trust/capsule contract.
- [`docs/ACCEPTANCE.md`](docs/ACCEPTANCE.md) — матрица обязательных проверок.
- [`docs/TEST_REPORT.md`](docs/TEST_REPORT.md) — исторический P1–P13 verification baseline.
- [`docs/P14_TEST_REPORT.md`](docs/P14_TEST_REPORT.md) — фактическое состояние P14.
- [`docs/HANDOFF.md`](docs/HANDOFF.md) — граница текущего handoff.
