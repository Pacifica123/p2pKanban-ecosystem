# Карта реализации P11–P13

## P11 — strict sandbox и offline kit

### Strict execution boundary

Linux strict sandbox использует доступные kernel primitives:

- user/mount/PID/network namespaces;
- Landlock;
- seccomp;
- explicit filesystem roots;
- отдельные dependency/build/signing phases.

`strict` fail-closed: если требуемая primitive не активируется, автоматического перехода в `standard` нет.

### Offline kit

`rn-apk kit create/import` переносит только точный набор catalog/plan/archive/license state, необходимый конкретному build plan.

Kit не включает project source, credentials, signing private keys или произвольный cache. Import проверяет signed metadata и archive inventory до изменения ContentStore.

## P12 — shell engine MVP

### Exact compatibility decision

Shell-engine разрешён только при exact signed HostPack match. Planner проверяет RN version, architecture, JS engine/Hermes ABI, runtime ABI digest, SDK/ABI и capabilities.

Forced shell при несовпадении завершается planning error.

### Direct assembly

Shell route использует direct Android tooling/AAPT2-oriented assembly без Gradle/JDK/NDK/CMake layers в FinalPlan, после чего переиспользует общий signing/verification/publication pipeline.

Runtime payload не может подменить manifest/DEX/native destinations вне allowlist.

## P13 — release hardening

### Launcher release и catalog rotation

Реализованы:

- domain-separated signed launcher release envelope;
- threshold verification;
- exact filename/size/SHA-256;
- sequence/rollback protection;
- signed catalog trust-root rotation, связанная с предыдущим typed-root fingerprint.

### SBOM, budgets, build discovery

- SPDX 2.3 SBOM;
- release budget model, bound к host ID/plan digest;
- durable build index;
- `rn-apk explain`.

### Recovery/fault injection

Fault-injection tests проверяют atomic boundaries download/extract/object/sign/output/index. Ошибка до commit не должна оставлять частично доверенный object/output.

## Внешние материалы

Репозиторий не содержит production publisher keys, release signing keys, production HostPacks или готовые Android tool payloads. P14 добавляет только локальный acceptance bootstrap, а не production trust ceremony.
