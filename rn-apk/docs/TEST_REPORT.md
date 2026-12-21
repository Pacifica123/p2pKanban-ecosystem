# Исторический отчёт P1–P13

Дата исходного baseline: 2026-08-08.

Этот документ фиксирует состояние до P14 и сохраняется как историческая граница. Актуальный статус bootstrap/runtime acceptance находится в [`P14_TEST_REPORT.md`](P14_TEST_REPORT.md).

## Подтверждённый P1–P13 baseline

На исходном дереве были пройдены:

```text
cargo fmt
cargo check
clippy -D warnings
cargo test
schema parse
shell syntax
release contract gate
host executable audit
source artifact audit
```

P11 подтвердил fail-closed strict sandbox model, versioned capability report, offline-kit import и immutable snapshot/overlay boundary.

P12 подтвердил exact HostPack selection и direct-shell fixture с AAPT2-oriented assembly contract.

P13 подтвердил threshold-signed launcher metadata, catalog trust rotation, release budgets, fault-injection invariants, SPDX/build-index primitives.

## Что исторически оставалось внешним

- реальные clean-Arch React Native Gradle builds;
- cold/warm/offline strict comparison;
- production HostPack/AAPT2 differential;
- реальные JKS/PKCS12/PKCS#8 release keys;
- device install/start/update-key tests;
- musl release lane и production release budgets.

Часть этих пунктов продвинута P14, но не следует считать этот исторический файл текущим acceptance report.
