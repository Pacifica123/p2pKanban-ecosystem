# Карта реализации P6–P10

## P6 — trusted Gradle model probe

`rn-apk-android` выполняет signed/catalog-resolved Gradle adapter и получает структурированный `rn-apk.gradle-model/v1`.

Probe разрешает значения, которые нельзя безопасно угадать статически:

- AGP;
- compile/min/target SDK;
- Build Tools;
- NDK/CMake;
- application modules/variants/outputs.

Adapter re-hash проверяется непосредственно перед и после Gradle. Console text не парсится как build model.

После P14 Gradle запускается напрямую через private JDK + Gradle distribution JAR, а не через POSIX `bin/gradle`, поэтому sandbox не зависит от host `uname/xargs/sed/tr`.

## P7 — compat build и collector

Compat-engine выполняет точные Gradle tasks из FinalPlan. Используются private:

```text
JAVA_HOME
GRADLE_USER_HOME
ANDROID_HOME / ANDROID_SDK_ROOT
NODE_BINARY
PATH
```

Output collector работает со structured metadata и не выбирает APK по случайному порядку файлов.

## P8 — signing, verification, publication

Поддержаны:

- stable development identity;
- JKS/PKCS12 import;
- PKCS#8 + X.509;
- release identity/certificate pin;
- project-signature verification without resign;
- official `zipalign` + `apksigner`;
- atomic output directory publication;
- build-report/provenance.

Секреты не сериализуются в plan/report/provenance.

## P9 — native и New Architecture

Probe отмечает native/New Architecture semantics. NDK/CMake добавляются только при необходимости и exact version resolution.

`reactNativeArchitectures` получает requested ABI plan. До signing проверяется наличие native `lib/<abi>/*.so` для каждого requested ABI. Затем выполняется official alignment verification.

## P10 — splits и monorepos

`OutputSelector` учитывает:

```text
module
variant
abi
density
language
universal
```

Выбор: exact selector → unique universal/unsplit → signed bundletool universal conversion. Неоднозначность возвращает `APK_OUTPUT_AMBIGUOUS`.

Поддержаны npm/Yarn workspace patterns и pnpm workspace graph. В graph попадают только локальные packages, достижимые из React Native проекта.

## Сохранённая граница безопасности

P6–P10 не дают права ослабить trust/sandbox model. Реальные kernel-enforced strict isolation/offline kit/HostPack/release-hardening добавлены в P11–P13.
