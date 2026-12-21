# Acceptance-runner для UserTestSpace

Для P15 и Kanban Android см. [внешние файлы, настройки сети и сборку](P15_DOWNLOADS.md). Передайте `--full-build`: без него успешный probe не означает готовность APK.

После успешного `devctl start` post-snapshot разворачивается в `UserTestSpace/<snapshot>/project`. Это disposable-копия, поэтому она подходит для runtime/integration acceptance лучше canonical checkout.

Скрипт:

```text
scripts/usertest-acceptance.sh
```

автоматизирует рутину, которую раньше приходилось выполнять вручную после каждого патча.

## Разделение ответственности

`devctl` check phase запускает:

```bash
bash scripts/check.sh
```

и проверяет исходники:

```text
rustfmt
→ cargo check
→ clippy -D warnings
→ tests
→ release build
→ schemas
→ host executable policy
→ release contract
```

UserTestSpace-runner проверяет внешнюю интеграцию:

```text
fresh post snapshot
→ release rn-apk
→ optional license import
→ bootstrap validate/reuse
→ doctor
→ plan --probe
→ real compat Gradle probe
→ optional full signed APK build
```

## Нормальный запуск

```bash
cd UserTestSpace/<latest>/project

./scripts/usertest-acceptance.sh \
  --project /path/to/P2PKANBAN_ANDROID/.../project
```

Можно также ошибочно вызвать его так:

```bash
zsh scripts/usertest-acceptance.sh ...
```

Runner обнаружит отсутствие Bash и перезапустит себя через `bash`. Рекомендуемый вариант всё равно — executable/shebang или явный `bash`.

## Почему нельзя sudo

Не запускайте:

```bash
sudo ./scripts/usertest-acceptance.sh ...
```

Runner завершится fail-fast. Причина техническая: root получает другой `HOME`/XDG state и тем самым другой:

- ContentStore;
- bootstrap download cache;
- catalog/trust root;
- Android license store;
- signing identity.

Результат выглядит как «rn-apk снова скачивает всё» или «потерял Gradle/licenses», хотя фактически используется другой пользовательский state.

## Общий Cargo target-cache

`target/` намеренно исключён из devctl snapshots. Чтобы каждый UserTestSpace не компилировал все Rust dependencies заново, runner по умолчанию использует:

```text
$XDG_CACHE_HOME/rn-apk/devctl-cargo-target
```

Это только development build-cache; исходники и acceptance-results остаются snapshot-local. Переопределение:

```bash
RN_APK_ACCEPTANCE_TARGET_DIR=/other/cache \
  ./scripts/usertest-acceptance.sh --project /path/to/project
```

## Bootstrap payload из локального каталога

Если конкретный upstream URL не проходит из текущей сети, заранее скачанный архив можно использовать без ручного копирования в внутренний cache:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --bootstrap-artifacts ~/rn-apk-bootstrap-artifacts
```

Runner передаст этот каталог как:

```bash
rn-apk bootstrap --artifact-dir ...
```

Поддерживаются upstream filename, `<seed-id>.archive` и `<sha256>.archive`. Во всех случаях digest обязан совпасть с pinned seed.

## Импорт Android licenses

Если лицензии ранее были приняты внешним `sdkmanager` внутри старого synthetic SDK:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --licenses-from /path/to/old/android-sdk/licenses
```

После импорта licenses живут в:

```text
$XDG_DATA_HOME/rn-apk/android-sdk-licenses/
```

Derived views пересоздаются автоматически.

## Полный APK

После стабильного probe:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --full-build
```

## Дополнительный source gate

Обычно `devctl start` уже выполнил source checks. Для независимого повторения:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/kanban/project \
  --with-gates
```

## Результаты

```text
acceptance-results/<timestamp>/
├── acceptance.log
├── summary.txt
├── doctor.json
├── doctor.exit
├── build-plan.json
├── probe-dist/
└── apk-dist/        # только --full-build
```

Acceptance-проект не используется как каталог результатов.
