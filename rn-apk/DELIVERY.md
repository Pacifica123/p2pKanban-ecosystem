# Состав поставки

Этот каталог содержит Rust-исходники `rn-apk` **P1–P16**. [P16](docs/P16_QUICKSTART.md): загрузка Gradle через GitHub, диагностика профилей и `build --bootstrap`. [Инструкция P15](docs/P15_DOWNLOADS.md) описывает проверяемый маршрут для Kanban Android. P15 добавляет профиль инструментов для probe до получения модели, отдельные кэши проекта, явные сетевые настройки и прямой запуск apksigner.jar через приватную Java.

P14 добавляет self-bootstrap для `linux-x86_64`, persistent Android license overlay и автоматизированный UserTestSpace acceptance lane. Сборщик использует private XDG state и не требует системной установки Node/JDK/Gradle/Android SDK.

Рекомендуемый порядок чтения:

1. [`README.md`](README.md) — пользовательский маршрут и основные команды.
2. [`docs/P14_BOOTSTRAP.md`](docs/P14_BOOTSTRAP.md) — bootstrap-профиль, локальные payload’ы и trust boundary.
3. [`docs/USERTEST_ACCEPTANCE.md`](docs/USERTEST_ACCEPTANCE.md) — реальный acceptance через devctl UserTestSpace.
4. [`docs/P14_TEST_REPORT.md`](docs/P14_TEST_REPORT.md) — исторические результаты P14.
5. [`docs/OPERATIONS.md`](docs/OPERATIONS.md) — эксплуатация, offline/signing/recovery.

В репозитории намеренно отсутствуют APK, upstream tool archives, production release keys, catalog publisher private keys и персональные Android license receipts. Bootstrap-пayload может быть скачан самим `rn-apk` или импортирован через `rn-apk bootstrap --artifact-dir`; в обоих случаях действуют закреплённые SHA-256.
