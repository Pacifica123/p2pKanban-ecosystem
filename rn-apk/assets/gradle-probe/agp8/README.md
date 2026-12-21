# Адаптер Gradle probe для AGP 8

`rn-apk-probe.init.gradle` — исходный payload первого поддерживаемого семейства `GradleProbe`.

Runtime не доверяет копии файла только потому, что она находится в репозитории. Bootstrap/release pipeline строит immutable layer, включает полный inventory в подписанный catalog, а launcher перед и после запуска проверяет фактический resolved object.

Adapter регистрирует read-only reporting task, использует структурированные AGP variant/output API и атомарно публикует `rn-apk.gradle-model/v1`. Console output считается только диагностикой и не используется как источник build model.
