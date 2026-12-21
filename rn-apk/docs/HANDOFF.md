# Передача состояния P1–P14

## Текущая граница

Репозиторий содержит рабочую Rust-архитектуру P1–P14 и development bootstrap lane для `linux-x86_64` Expo 57 / React Native 0.86.

Source gate пройден через devctl. Реальный Kanban acceptance уже подтверждает analyzer/planner/private Gradle/AGP integration, но end-to-end signed APK + device smoke всё ещё является незакрытым внешним gate.

## Что находится в репозитории

- source code и schemas;
- pinned bootstrap metadata/hashes;
- Gradle probe source payload;
- source/release/acceptance scripts;
- документация и trust contracts.

## Что намеренно находится вне репозитория

- upstream tool archives;
- Android license acceptance пользователя;
- production catalog private keys;
- release signing keys;
- production HostPack payloads;
- device credentials/USB state;
- готовые APK/AAB.

Pre-downloaded tool archive может быть передан через `rn-apk bootstrap --artifact-dir`; это не меняет pinned digest trust.

## Инварианты, которые нельзя ослаблять

1. Никакого fallback на host Node/Java/Gradle/SDK.
2. Никакого `shell=true`/`sh -c` для проектных команд.
3. Никакого silent downgrade `strict -> standard`.
4. Никакого принятия artifact только по имени/URL: нужен pinned SHA-256.
5. Никакого смешения mutable license/signing state с immutable ContentStore objects.
6. Никакого автоматического превращения local bootstrap trust в production release trust.
7. Никакого `sudo` для обычного development/acceptance state.

## Следующий практический критерий

На чистом Arch-based Linux без системных JDK/JRE/Android SDK/Gradle:

```text
rn-apk bootstrap
→ doctor
→ plan --probe
→ compat probe
→ release assemble
→ dev/release signing
→ verify
→ install/start APK
```

должен завершиться без ручного вмешательства в synthetic views.
