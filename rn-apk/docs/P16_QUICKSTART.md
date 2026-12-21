# P16 · первый запуск и восстановление после ошибки Gradle

База патча: rn-apk P15, commit 6fe5b4f. Патч применяется только в workspace rn-apk. В Android-проект ничего копировать не нужно. ZIP содержит все изменённые файлы. Сборка CLI — Linux x86_64, Rust 1.97.1, без sudo.

## Сборка CLI

Поместите ZIP в patches/ рабочего пространства rn-apk, проверьте `devctl plan` и примените `devctl start --no-push` для локального коммита без отправки. Затем из корня **нового** UserTestSpace со срезом rn-apk:

```bash
cargo build --locked --release
bin="$(realpath "${CARGO_TARGET_DIR:-target}/release/rn-apk")"
"$bin" --version
```

Должно быть `rn-apk 0.4.0-p16.0`. Не используйте путь к предыдущему UserTestSpace. Для zsh и bash достаточно одной строки на команду, переходить между каталогами не требуется.

## Одна команда

Укажите путь к расходуемой копии Android-проекта, где находятся package.json, package-lock.json и android/. Установка зависимостей — внутри отдельного snapshot.

```bash
project=/absolute/path/to/mobile
"$bin" build "$project" --bootstrap --network build --abi arm64-v8a --output "$HOME/kanban-dist"
```

Для проекта без rn-apk.toml и HostPack это compat, release, standard, dev. Стандартный режим исполняет проектный код с доступом к сети: используйте только доверенный проект. Для собственной конфигурации значения можно явно закрепить через `--engine compat --variant release --sandbox standard --signing dev`. Dev-подпись не заменяет production-ключ. Если регламент проекта разрешает выпуск APK только через Expo Web, ограничьтесь проверкой ниже.

## Проверить модель без выпуска APK

```bash
"$bin" build "$project" --bootstrap --network build --abi arm64-v8a --stop-after probe --output "$HOME/kanban-probe-$(date +%s)" --json-events
```

Для probe нужен новый каталог вывода. Для обычной сборки --output задаёт родительский каталог. Этапы идут в stderr, событие об артефакте при --json-events — в stdout. Успешный probe публикует модель Gradle и план, не APK.

## Если bootstrap оборвался

- P15 отклонял переход downloads.gradle.org → github.com → release-assets.githubusercontent.com. В P16 промежуточный хост разрешён именно для Gradle. Для каждого архива проверяются источник, каждый HTTPS-редирект, лимит размера и закреплённый SHA-256.
- Повторите команду с --bootstrap или отдельно `"$bin" bootstrap`. Сохраняйте те же XDG_CACHE_HOME и XDG_DATA_HOME. Завершённые архивы проходят повторную проверку и используются снова. Загрузка оборванного файла начинается с начала. Состояние P15 не нужно удалять. Не начинайте с --force.
- Если хост недоступен, скачайте файл по указанной в ошибке ссылке с исходным именем. Для всех восьми архивов из каталога rn-apk: `bash scripts/fetch-p15.sh "$HOME/rn-apk-archives"`. Передайте `--artifact-dir "$HOME/rn-apk-archives"` вместе с --bootstrap. Это не offline-режим: недостающие архивы запрашиваются по сети. Для npm и Maven нужны отдельные загрузки. Список URL, SHA-256 и инструкция по JKS: [P15_DOWNLOADS.md](P15_DOWNLOADS.md). Менять XDG-каталоги при обычном обновлении не требуется.
- При прокси явно задаются RN_APK_HTTPS_PROXY (HTTP(S) URL без пароля и логина), RN_APK_NO_PROXY и при необходимости RN_APK_CA_FILE (абсолютный путь к PEM). Bootstrap не наследует системный прокси автоматически. Для JVM с частным CA отдельно нужен RN_APK_JAVA_TRUST_STORE. В обычной сети ничего экспортировать не нужно.
- --bootstrap не включается неявно, несовместим с --offline, --network none, --stop-after plan и явными --catalog/--trust-root. Для внешнего каталога обновляйте пару через её владельца. Не подменяйте чужой trust root.
- `"$bin" doctor "$project"` — статическая проверка, она может показать неизвестные до probe параметры Android. BOOTSTRAP_REQUIRED означает отсутствие каталога. Если указан PACKAGE_MANAGER_VERSION_UNKNOWN, посмотрите на причину: P16 различает отсутствие каталога, отсутствие подходящего профиля RN и отсутствие версии npm в профиле. У Expo 57 / RN 0.86.0 с npm-lockfile профиль rn-apk выбирает npm 10.9.8. Редактировать package.json для этого не нужно.
