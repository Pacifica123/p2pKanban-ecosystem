# L-R3 — восстановление control plane после reboot (2026-12-01)

Цель: после нормальной перезагрузки Linux, при включённом Docker и прежнем
здоровом deployment L-R2, управление обновлениями `127.0.0.1:8765` доступно
без запуска bootstrap, launcher или какого-либо checkout. Не подменяет L-R2,
не восстанавливает утраченные данные/состояние и не запускает web Docker stack.

## Установка на Manjaro поверх принятого L-R2

1. Применить devctl-патч. Не запускать повторный `start`, `update` или `adopt-running`.
   Devctl-проверки не включают сервисы и не меняют хост.
2. Из нового `web/`, **обычным пользователем — владельцем runtime**:

   ```bash
   python -B tools/control_autostart.py enable --dry-run
   loginctl show-user "$USER" -p Linger
   ```

   `dry-run` проверяет ready runtime, локальный Docker daemon, systemd manager,
   отсутствие конфликтующего unit и показывает путь, состояние linger. Не пишет
   файлы и не активирует сервис. Для запуска до графического/терминального входа
   нужен systemd user manager с linger. Если `Linger=no`, явно разрешить его:

   ```bash
   loginctl enable-linger "$USER"
   ```

   Возможен запрос авторизации polkit/администратора. Без подтверждённого linger
   `enable` безопасно откажется: автозапуск лишь после входа не считается boot-ready.
   Docker должен стартовать независимо: для штатного rootful Docker проверить
   `systemctl is-enabled docker.service`; при необходимости владелец включает
   его через `sudo systemctl enable docker.service`. Для rootless Docker проверить
   собственный `systemctl --user is-enabled docker.service`. Эти настройки не
   меняются L-R3. Compose уже использует `restart: unless-stopped` для четырёх
   сервисов и `restart: "no"` для успешно завершённого bootstrap-init.
3. Включить:

   ```bash
   python -B tools/control_autostart.py enable
   python -B tools/control_autostart.py status --require-ready
   ```

   `enable` не вызывает Compose, Docker up/down/start/pull/build, не заменяет
   installed bootstrap/control scripts и не меняет образы, state или историю.
   Копирует только helper в постоянный runtime (`tools/control_autostart.py`),
   пишет приватную `.dev-bootstrap/control-autostart.json` (root, engine ID,
   локальный `unix:///...` socket, без секретов), атомарно устанавливает
   `$XDG_CONFIG_HOME/systemd/user/p2pkanban-web-control.service` (по умолчанию
   `~/.config/systemd/user/`) и вызывает `systemctl --user daemon-reload` и
   `enable --now`. Существующий control plane того же runtime не останавливает.
   Если unit, fragment, drop-ins или активная конфигурация отличаются — отказ.
   При сбое systemctl после копирования helper/unit остаются для безопасного
   повторного enable; успех установки проверять `status --require-ready`.

## Механизм

User unit, `WantedBy=default.target`, `Restart=always`, `RestartSec=10s`,
`KillMode=control-group`, `UMask=0077`. Абсолютный системный `/usr/bin/python3`
и абсолютный путь helper, не Python из venv/checkout. Учитывается путь XDG_DATA_HOME
при установке; service при загрузке восстанавливает его из своего расположения,
а не из shell. Пинится наблюдавшийся Docker Unix socket и сверяется daemon ID
маркера L-R2. Другой context/daemon не получает права на управление.

Supervisor проверяет состояние примерно каждые 10 с (плюс время проверок).
Если control plane уже отвечает с тем же `projectRoot`, повторного запуска нет;
устаревший, но живой script автоматически не останавливается, чтобы не оборвать
update job. Если его нет, но порт занят, supervisor не завершает чужой процесс.
Если `pending`, state отсутствует, `stopped`, `starting` или `failed`, запуск
не производится. На свободном порте захватывает общий runtime operation lock,
повторно проверяет state, daemon, inventory всех пяти Compose services,
изображения, ожидаемые named mounts, health, gateway port/bind, `healthz` и
доступный active source в постоянном runtime. Не читает исторические пути
`com.docker.compose.project.working_dir/config_files`: они могут ссылаться на
уже отсутствующий UTS. Container/image IDs после штатного update могут меняться;
для восстановления проверяется текущая конфигурация, не исторический inventory
из маркера миграции.

При подтверждении запускает новый Python child из runtime; child сначала bind-ит
loopback TCP socket, затем создаёт тот же `ControlApplication`, который использует
штатный control plane. Поэтому гонка занятого порта не перезаписывает token/job
state. Сохраняются существующие CORS/token/protocol; новый HTTP API не вводится.
Control plane работает на прежнем порту 8765. После выхода child — повторная
проверка и восстановление, если deployment по-прежнему running. При SIGTERM
supervisor разматывает operation lock. При ручном stop/reset существующий
bootstrap прекращает control plane; supervisor его не воскрешает.

Установленный helper остаётся независимо от checkout и обновления web images.
Последующий `enable` с тем же содержимым идемпотентен; замена активного helper
или смена Docker socket запрещена без явного безопасного останова службы.
Новые release bundles содержат helper, но они не включают его автоматически.

## Приёмка B/D

Сохранить вывод `status --require-ready` и boot ID **до** перезагрузки, затем
выполнить штатную перезагрузку ОС вне активного update/rollback/start/stop.
После загрузки не запускать bootstrap, launcher, наблюдатель watch-updates вручную.
Из произвольного каталога или без checkout (POSIX shell):

```bash
cat /proc/sys/kernel/random/boot_id
systemctl --user is-enabled p2pkanban-web-control.service
systemctl --user is-active p2pkanban-web-control.service
journalctl --user -b -u p2pkanban-web-control.service --no-pager -n 40
python -B "${XDG_DATA_HOME:-$HOME/.local/share}/p2pkanban/web/tools/control_autostart.py" status --require-ready
curl --fail --silent http://127.0.0.1:8765/health
```

Ожидается новый boot ID, enabled/active unit, `linger=true`, `bootEnabled=true`,
`controlReady=true`, `controlCurrent=true`, `verifiedReady=true`, `phase=ready`,
`deploymentStatus=running`. `status --require-ready` не вносит изменений и
возвращает 1 при неподтверждённой готовности. UTS: `web.test-control-autostart`
(детерминированная модель) и негейтирующий host check `web.control-autostart-ready`.
Проверка ready без смены boot ID — не доказательство reboot. Сверить URL, IDs
контейнеров/образов и named volumes (как в L-R2), открыть прежнюю доску и updater
в браузере, не инициируя update ради проверки. Для дополнительной проверки
восстановления child допустимо вне активного update штатно завершить подтверждённый
control plane через его `/internal/shutdown` (не публиковать token) и проверить
новый health; не использовать `killall`/`pkill` и не останавливать Docker.

## Ограничения / обслуживание

- Linux/systemd user service, обычный владелец runtime, локальный Unix Docker
  socket; Windows, Docker Desktop/npipe и remote Docker не покрыты L-R3.
- Docker и доступный домашний/данный раздел обязаны подняться при загрузке. Если
  Docker выключен, контейнеры были намеренно остановлены, deployment повреждён
  или порт занят, supervisor ждёт/отказывает, не чинит это силой. Логи переходов
  в journal. Не обещает таймерную границу готовности при медленном Docker.
- При внезапном SIGKILL/обесточивании или reboot во время мутации может остаться
  L-R2 `.web-operation.lock` или `update.lock`. Старый lock содержит PID без
  надёжной идентичности boot; автоматическое удаление недопустимо. Проверить
  процесс/дочерние jobs и состояние deployment, затем использовать документированную
  процедуру L-R2. Восстановление прерванного обновления не входит в L-R3.
- Зависший, но живой процесс, удерживающий порт, не убивается автоматически.
  Если `controlCurrent=false` при живом старом control script, выполнить штатный
  `watch-updates` только после завершения активного job либо проверить после reboot.
- Для явного отключения **вне любой операции обновления**:
  `systemctl --user disable --now p2pkanban-web-control.service`. Не отключать
  linger автоматически — он может быть нужен другим приложениям. Файлы helper,
  unit и конфигурация остаются; повторный enable возвращает режим. При disable
  внешне запущенный (не в cgroup unit) control plane не останавливается.
- Сервис использует cgroup systemd: его ручной stop/restart может прервать child
  update, поэтому не выполнять во время обновления. Сами Docker контейнеры
  в cgroup Docker daemon, а не helper. Старые bootstrap до L-R2 не использовать.
- L-R4 (launcher) и L-R5 (удаление UTS + комплексный reboot) не входят в патч.
  Реальный Docker/systemd user manager/перезагрузка не проверены в среде агента.
