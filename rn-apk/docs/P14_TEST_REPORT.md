# P14 — отчёт о проверках

Дата актуализации: 2026-08-13.

## Подтверждённое состояние

После devctl-синхронизации P14 source gate прошёл на рабочем хосте. Подтверждены `rustfmt`, `cargo check`, `clippy -D warnings`, unit/component tests и release build через `scripts/check.sh`.

Runtime acceptance на реальном Expo 57 / React Native 0.86 Kanban-проекте продвинулся дальше статического анализа:

- `rn-apk bootstrap` материализовал 9 toolchain layers;
- `doctor` корректно распознал npm 10.9.8, RN 0.86, Gradle 9.3.1, Hermes/New Architecture;
- `plan --probe` сформировал catalog-bound plan;
- direct Gradle launcher через private JDK устранил зависимость от host `uname/xargs`;
- реальная Gradle/AGP конфигурация дошла до Android NDK license boundary;
- persistent Android license overlay реализован.

Полная signed-APK acceptance пока **не объявлена пройденной**.

## Исправленные дефекты P14

В ходе реального acceptance обнаружены и закрыты:

1. неполный redirect handling Gradle payload;
2. поддержка verified pre-downloaded Gradle archive;
3. root package exposure в synthetic SDK;
4. избыточное literal URL binding Wrapper/catalog;
5. зависимость POSIX Gradle launcher от host `uname/xargs`;
6. устаревший fake-Gradle probe fixture;
7. смешение immutable SDK view с mutable Android license state;
8. UserTestSpace runner, ломавшийся при явном `zsh`;
9. запуск acceptance через `sudo`, создававший чужой XDG/cache;
10. отсутствие штатного `bootstrap --artifact-dir` для вручную скачанных payload’ов.

## Обязательный source gate

```bash
bash scripts/check.sh
```

Эквивалентная основа:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo build --release
```

## Обязательный runtime gate

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/real/react-native-project
```

Для полного критерия успеха:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/real/react-native-project \
  --full-build
```

Acceptance считается полной только после появления подписанного APK, официальной verification и установки/запуска на Android-устройстве либо эквивалентном независимом device lane.
