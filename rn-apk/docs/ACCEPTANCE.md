# Матрица acceptance-проверок

## 1. Обязательный source gate

Для каждого devctl-патча:

```bash
bash scripts/check.sh
```

Внутри должны пройти как минимум:

```bash
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo build --locked --release
```

Дополнительно проверяются JSON schemas, запрет undeclared host executables и release contract.

## 2. Component coverage

| Этап | Что обязан подтверждать |
| --- | --- |
| P1 | paths/config/process runner, cancellation, redaction |
| P2 | signed catalog, ContentStore, archive safety, GC/leases |
| P3 | analyzer, digest-bound plans, static facts |
| P4 | toolchain materialization/resolution |
| P5 | frozen JS dependency install, Metro inventory |
| P6 | signed Gradle model probe и structured model |
| P7 | compat task selection и structured output collection |
| P8 | signing, zipalign/apksigner verification, atomic publication |
| P9 | NDK/CMake/New Architecture/ABI coverage |
| P10 | split/universal selection и workspace graph |
| P11 | strict sandbox + offline kit |
| P12 | exact HostPack + shell assembly |
| P13 | release trust/SBOM/budgets/fault recovery/build index |
| P14 | pinned bootstrap, local artifacts, license overlay, UserTestSpace runtime lane |

## 3. Runtime acceptance через UserTestSpace

После успешного `devctl start`:

```bash
cd UserTestSpace/<latest>/project
./scripts/usertest-acceptance.sh --project /path/to/real/react-native-project
```

Этот gate обязан пройти:

```text
release rn-apk
→ bootstrap validate/reuse
→ doctor
→ plan --probe
→ real Gradle probe
```

Если upstream payload уже скачан вручную:

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/project \
  --bootstrap-artifacts /path/to/artifacts
```

## 4. Full APK acceptance

```bash
./scripts/usertest-acceptance.sh \
  --project /path/to/project \
  --full-build
```

Критерии:

1. compat assemble завершён;
2. выбран единственный ожидаемый APK/AAB route;
3. APK нормализован;
4. подпись создана/проверена согласно policy;
5. `zipalign` и `apksigner verify` проходят;
6. build report/provenance опубликованы атомарно.

## 5. Device lane

Production acceptance требует внешнего device test:

```text
install APK
→ launch application
→ базовый smoke
→ повторная установка обновления тем же certificate
```

Unit/component fixture не заменяет этот gate.

## 6. Strict/offline lane

Отдельно проверяются:

- cold online build;
- warm build;
- imported offline kit;
- air-gapped `--offline --sandbox strict`;
- отсутствие silent host fallback;
- корректный stable error при недоступном kernel primitive.

## 7. Release boundary

Организационный release требует независимо reviewed catalog/trust root, release signing identity, release budgets и launcher metadata. Local bootstrap trust используется только для development/acceptance, если явно не проведена отдельная trust ceremony.
