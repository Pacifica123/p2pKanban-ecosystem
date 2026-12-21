# Карта реализации P1–P5

Этот документ фиксирует фундаментальный слой `rn-apk`. Актуальный runtime/bootstrap status см. в `P14_*` документах.

## P1 — paths, config, process runner

Основные crates: `rn-apk-core`, `rn-apk-cli`.

Реализовано:

- typed absolute/relative/executable paths;
- запрет traversal/unsafe join;
- layered config и CLI overrides;
- shell-free `Command` execution;
- очищенное окружение и явный env allowlist;
- cancellation/process-group termination;
- stable error IDs/categories/exit codes;
- redaction секретов из диагностик.

Инвариант: проектный ввод не превращается в shell command string.

## P2 — ContentStore и signed catalog

Основной crate: `rn-apk-store`.

Реализовано:

- content-addressed objects по SHA-256;
- безопасная extraction ZIP/tar.xz/tar.gz;
- лимиты размера/entries и traversal protection;
- полный inventory распакованного layer;
- atomic object commit;
- signed catalog + trust root verification;
- layer dependencies/expose/entrypoints/smoke;
- refs, leases и GC;
- download policy и redirect allowlist.

Инвариант: toolchain materialization использует только верифицированный catalog/object state.

## P3 — analyzer и планы

Основной crate: `rn-apk-project`.

Analyzer собирает факты о:

- package manager/lockfile;
- React Native;
- Node constraint;
- Gradle Wrapper;
- AGP/SDK/Build Tools/NDK/CMake, если они статически точны;
- Hermes/New Architecture/native evidence;
- opaque inputs.

Planner строит digest-bound DraftPlan, BootstrapPlan и FinalPlan. Unknown Android facts не угадываются: они либо задаются override, либо разрешаются trusted Gradle probe.

## P4 — portable toolchain

Resolver материализует только layers, выбранные планом, и строит synthetic view. Host installation не используется как fallback.

Основные свойства:

- exact kind/version/platform resolution;
- dependency closure;
- deterministic expose paths;
- private tool entrypoints;
- license state отдельно от immutable object;
- view validation против undeclared paths.

Первоначальная архитектура P4 получила реальный self-bootstrap только в P14.

## P5 — JS dependencies и Metro

Реализовано:

- определение npm/Yarn/pnpm по активному lockfile;
- frozen/immutable install semantics;
- private Node/package-manager entrypoints;
- отдельный dependency network phase;
- source snapshot/digest binding;
- Metro entry/bundle/assets inventory;
- Hermes decision как часть plan facts.

JS dependency resolution не получает произвольный host PATH. Build/report связываются с lockfile/source digest.
