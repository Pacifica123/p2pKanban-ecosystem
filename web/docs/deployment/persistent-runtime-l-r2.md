# L-R2 — постоянный runtime web и безопасный перенос

01.12.2026. Bootstrap 1.7.0. Web VERSION и версия работающего image не меняются при переносе. A — модельные и статические проверки; B/D — приёмка на настоящем хосте.

## Причина и граница

L-R1 определяет установку по Docker/pacman независимо от исходников, но не владеет deployment. Прежний `adopt-running` переносил управление в `<workspace>/runtime/p2pkanban-node`, регистрировал конкретный checkout и обнулял `releaseHistory`. Это не переживает удаление workspace и теряет часть возможностей отката. L-R2 заменяет этот путь; схемы синхронизации, HTTP API, Compose project и volumes остаются прежними.

| Сущность | Источник истины после L-R2 |
|---|---|
| Исходники разработки | Git / любой checkout; не deployment |
| Управляющие скрипты, state, active release, rollback history, backups/reports | постоянный пользовательский runtime |
| Контейнеры, images, сетевой адрес и здоровье | локальный Docker daemon / HTTP |
| Данные PostgreSQL и bootstrap secrets | существующие named volumes `p2pkanban-bootstrap_postgres_data`, `p2pkanban-bootstrap_bootstrap_secrets` |
| Control plane | loopback `127.0.0.1:8765`, владелец — runtime |

Linux: `${XDG_DATA_HOME:-$HOME/.local/share}/p2pkanban/web`. Windows: `%LOCALAPPDATA%/p2pkanban/web` (fallback `~/AppData/Local`). Один runtime на пользователя, фиксированный Compose project на daemon. XDG/LOCALAPPDATA должны оставаться постоянными между сессиями. Путь не допускается внутри checkout, devctl workspace или UserTestSpace; runtime на Unix принадлежит пользователю, `0700`. Windows ACL этой реализацией не выставляются и на Windows хосте не проверены. Не хранить runtime на автоматически очищаемом диске.

Маркер `.dev-bootstrap/persistent-runtime.json`: schema `p2pkanban-persistent-runtime/1`, root, Compose project, Docker engine ID, фаза `pending`/`ready`, при переносе — путь-источник, отпечатки state/management и идентификаторы наблюдавшихся контейнеров/images. Маркер — метаданные локального управления, не доказательство здоровья узла и не переносимый сертификат. Сессия control plane создаётся в новом root, старый token не копируется. Дампы и логи могут содержать личные данные; не включать runtime в devctl/публичные архивы. Обычная установка создаёт runtime прежде первого запуска; если есть чужой/старый stack, остатки известных volumes или legacy state, автоматического повторного развёртывания нет.

## Принятие существующего узла на Manjaro (явная операция)

Сначала применить L-R2 через devctl, не запускать `reset`, `stop`, обычный bootstrap или UI-обновление ради миграции. Не удалять старые UTS-копии. Из **обновлённого** `web/`:

```bash
python -B bootstrap.py adopt-running --dry-run
python -B bootstrap.py adopt-running
python -B bootstrap.py runtime-status
python -B bootstrap.py status --json
```

Dry-run только читает Docker/state/control и проверяет ссылки на релизы и backup/report; не создаёт runtime, lock или процессы. Реальная команда:

1. Подтверждает локальный socket/npipe, ID daemon, ровно один штатный набор сервисов, четыре healthy сервиса и завершённый bootstrap-init, ожидаемые образы и точные mount destinations (никаких bind mounts), однозначный gateway port/bind и `healthz`. Выбирает согласованные labels web/backend, а не потенциально устаревшие labels gateway. Сверяет state, image tag/revision, active source и версию; сохраняет наблюдаемые значения настройки relays/min ack. Нестандартный Compose layout не переносится автоматически.
2. Берёт lock постоянного runtime и прежний `update.lock`; проверяет отсутствие активного update job. Старый bootstrap (до L-R2) не знает нового lock: на время переноса не запускать никакие другие bootstrap/launcher/Docker команды, обновление из UI и не переключать Docker context. Lock не защищает от ручного вмешательства в Docker.
3. В staging того же файлового раздела копирует исходники старого root и нужные `.dev-bootstrap` каталоги (releases, backups, update-reports, launcher-backups, container-runs, offline receipt). Сохраняет историю, переносит ссылки на прежний базовый source в `releases/lr2-legacy-base/source`, проверяет существование и fingerprint упомянутых release sources, SHA-256 упомянутых backup/report. Не переносит `.git`, корневые `.env`, build/dependency-каталоги обычного source, старые control/job token/lock. Содержимое исходников копируется как найдено; это не доказывает побайтное соответствие ранее собранному image, если checkout уже редактировали. Новые управляющие скрипты отделены от копии прежнего базового source. Не создаёт новый pg_dump и не копирует сами Docker volumes.
4. Публикует каталог одним rename с маркером `pending`, без перезаписи ранее существовавшего runtime. Это атомарная видимость для штатных процессов, не гарантия восстановления после внезапного обесточивания (fsync всей копии не реализован). Повторно проверяет state, контейнеры, image IDs, port, health, Docker ID. Останавливает только подтверждённый старый control plane штатным token; не завершает неизвестные процессы. Запускает новый control plane и проверяет root/script identity; новый control plane не ставит update job до `ready`. Повторно сверяет наблюдения и завершает маркер `ready`.
5. При сбое до публикации staging удаляется, legacy остаётся. После публикации — `pending`, штатные мутации заблокированы; пытается вернуть прежний control plane, если его ранее остановили и порт свободен. Контейнеры не перезапускаются и не пересоздаются ни в одной ветке миграции. Исправить blocker, повторить `adopt-running`; сравниваются исходные идентификаторы и копии state/release/backup/management. Если старый deployment уже изменился или копия повреждена, автоматического перезаписывания нет. Сохранить оба root, предоставить `runtime-status` и сообщение об ошибке координатору. При прерывании процесса может остаться `.web-operation.lock` или legacy `update.lock`; удалять lock только после проверки PID, отсутствия живого процесса/дочернего update и проверки текущего deployment.

Успех: `phase=ready`, `daemonMatches=true`, `controlReady=true`, тот же порт и image tag. Повторный `adopt-running` зарегистрированного runtime идемпотентен: не копирует файлы и не рестартует controller. `runtime-status` не выдаёт token, env или содержимое данных.

## Приёмка на хосте B/D

До/после переноса сохранить не секретный inventory (один и тот же Docker context):

```bash
# Из обновлённого web/; первый снимок — до adopt-running.
ids() {
  docker ps -aq --no-trunc --filter label=com.docker.compose.project=p2pkanban-bootstrap |
    while read -r id; do docker inspect --format '{{.Id}} {{.Image}}' "$id"; done | sort
}
ids > /tmp/lr2-before.ids
python -B bootstrap.py adopt-running --dry-run
python -B bootstrap.py adopt-running
ids > /tmp/lr2-after.ids
diff -u /tmp/lr2-before.ids /tmp/lr2-after.ids
python -B bootstrap.py runtime-status
python -B bootstrap.py status --json
python -B bootstrap.py stop --dry-run
```

`diff` должен быть пуст, web остаётся по прежнему URL, `stop --dry-run` показывает Compose file внутри постоянного runtime, не в UTS. Убедиться, что volumes по-прежнему подключены к прежним контейнерам; открыть существующую доску (без создания/удаления реальных данных), проверить доступ к updater из web. Из ещё одной копии **с L-R2** повторить `runtime-status`, `status --json`, `stop --dry-run`, сравнить root/port/version. Для реального удаления UTS и перезагрузки дождаться L-R3/L-R4/L-R5. Не удалять старый root сейчас: после переноса он остаётся резервом; Docker labels могут продолжать ссылаться на старый source до последующих штатных Compose операций.

## Эксплуатация после ready

Команды bootstrap из любого **обновлённого** checkout делегируются скрипту стабильного root, с сохранением caller cwd для явных путей. Прямой вызов `python -B ~/.local/share/p2pkanban/web/bootstrap.py ...` работает при стандартном XDG. Для последующих мутаций проверяется ID daemon и захватывается общий operation lock; `status --json` при неподтверждённом daemon не объявляет работающий узел. Старый bootstrap до L-R2 этим правилам не подчиняется: не использовать его для управления. CLI `start` для установленного узла по умолчанию использует существующие images (`--no-build`); явная смена исходников — `start --source-dir /path/to/web` (сборка) либо `update`. Порт и listen из state, менять можно явными параметрами. Прежний `reset --yes` по-прежнему уничтожает Docker данные по явной команде; marker/root при этом остаются, повторная установка использует базовый runtime source или явно заданный `--source-dir`. Данное поведение удаления будет проверено в L-R4.

Чистая offline установка остаётся `bundle-import` → `start --offline`: проверенный receipt копируется в новый root с перепроверкой fingerprints/image IDs. Импорт до миграции с остатками deployment запрещён. При активном отдельном release `start --offline`/`bundle-import` пока явно отклоняются: базовый receipt не должен подменять активный release. Использовать `start --no-build` для существующих images; восстановление отсутствующих image активного release из bundle требует отдельного решения. Если в обновлении нет L-R2 management helper, существующие управляющие скрипты не заменяются старой реализацией.

## Блокеры и следующие этапы

- Реализован перенос только подтверждённого здорового штатного Compose stack с доступными state/active source/историей. Утраченный state, удалённый source, остановленный/частичный stack, дополнительный сервис, другой daemon, неразрешимая история backup, чужой controller или нестандартные mounts — безопасный отказ, не переустановка. Ранее выполненное workspace-adopt с утраченной историей не восстанавливается из воздуха.
- Реальные Docker Compose, Манжаро, Windows, pg_dump и reboot в среде агента не запускались. Не выдавать сохранение inventory в модели за доказательство хостовой сохранности данных. Перенос не меняет Docker restart policy и не устанавливает systemd user unit.
- L-R1 GUI guard остаётся прежним: после L-R2 launcher может всё ещё показывать web read-only из чужого checkout. Маршрут действий launcher будет изменён в L-R4. ABL не меняется. L-R3 добавляет отдельное явное [включение автозапуска control plane](control-autostart-l-r3.md), L-R5 — фактическое удаление UTS и reboot. Схема `launcher-entry/1` не меняется.
