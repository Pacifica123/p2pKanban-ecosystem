# Эксплуатация rn-apk

## 1. Preflight

Проверить хост и исходники:

```bash
bash scripts/check.sh
./target/release/rn-apk --help
```

Обычная эксплуатация не требует `sudo`. Не запускайте `bootstrap`, `build` или UserTestSpace acceptance от root: XDG state пользователя является частью identity/cache boundary.

## 2. Bootstrap

Обычный вариант:

```bash
rn-apk bootstrap
```

При недоступном upstream URL:

```bash
rn-apk bootstrap --artifact-dir ~/rn-apk-bootstrap-artifacts
```

Локальные payload’ы всё равно проходят pinned SHA-256 verification.

Повторный запуск должен переиспользовать корректный signed state. Для осознанной реконструкции локального bootstrap catalog:

```bash
rn-apk bootstrap --force
```

## 3. Android licenses

Импорт уже принятых license-файлов:

```bash
rn-apk capsule license import-android \
  --from /path/to/android-sdk/licenses
```

Persistent state:

```text
$XDG_DATA_HOME/rn-apk/android-sdk-licenses/
```

Не редактируйте synthetic views вручную.

## 4. Анализ и probe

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

`doctor ok=false` допустим, если blocker прямо требует trusted Gradle model probe.

## 5. Сборка и подпись

Development:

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

Release identity импортируется отдельно через `rn-apk key import`. Пароль передаётся environment variable и не должен попадать в plan/report/provenance.

`--signing project` только проверяет существующую подпись и expected certificate.

## 6. Offline kit

```bash
rn-apk kit create \
  --from-plan build-plan.json \
  --catalog signed-catalog.json \
  --trust-root trust-root.json \
  --output project.rnkit

rn-apk kit import project.rnkit --trust-root trust-root.json
rn-apk build /path/to/project --offline --sandbox strict ...
```

Offline kit не должен содержать project source, credentials, arbitrary cache или signing private material.

## 7. Shell engine

Использовать только при exact signed HostPack match. Forced shell без полного compatibility match обязан завершиться planning error. Успешный shell FinalPlan не содержит Gradle/JDK/NDK/CMake layers.

## 8. Release trust

Поддерживаемые операции:

```bash
rn-apk release verify ...
rn-apk release rotate-catalog-trust ...
rn-apk release sbom ...
rn-apk release check ...
```

Rotation должна быть подписана текущим threshold и связана с предыдущим typed-root fingerprint/sequence.

## 9. Диагностика

```bash
rn-apk explain <build-id> --json
```

При ошибках проверять в таком порядке:

1. stable error ID;
2. report/provenance/build index;
3. XDG cache/data принадлежит ожидаемому пользователю;
4. catalog/trust root verification;
5. наличие bootstrap object/archive;
6. license overlay;
7. project digest/lockfile drift;
8. sandbox capability report.

## 10. Recovery

- повреждённый cached payload: удалить конкретный corrupt object/download и повторить bootstrap;
- повреждённый signed catalog: расследовать, затем только осознанно `bootstrap --force`;
- загрязнённый synthetic view: удалить derived view или импортировать license state штатной командой; canonical ContentStore не редактировать;
- failed devctl patch: использовать `failed_*.zip` и check log как source of truth, затем выпустить следующий patch поверх post/pre boundary.
