# L-R: независимость установки от копии исходников

2026-12-01. L-R5, версия launcher 0.5.3. Реализация A; приёмка B/D открыта.

| Этап | Задача | Состояние |
|---|---|---|
| L-R1 | Обнаружение фактических установок web и ABL независимо от checkout | A: реализовано; B/D: ждёт хоста |
| L-R2 | Постоянный runtime web и безопасный перенос существующего deployment | реализовано, успех принят по условию |
| L-R3 | Автоматическое восстановление control plane после перезагрузки | реализовано, успех принят по условию |
| L-R4 | Управление установленными приложениями из любого экземпляра launcher | A: реализовано; B/D: ждёт хоста |
| L-R5 | Приёмка после смены и удаления UserTestSpace-копий, перезагрузки ОС | наблюдатель и исправление stop/start; B/D ждёт хоста |

## Воспроизведённая причина на уровне кода

- `web/tools/container_bootstrap.py:launcher_status_payload` возвращает `installed=false`, если `load_state(project_root)` пуст; реальный Compose stack ещё не опрошен. Даже валидный state файла другой копии не нужен Docker, чтобы держать контейнеры.
- `launcher_app/state.py` ранее вызывал status только при доступном `<dir>/launcher.json` и подменял installation label при `checkout=absent`. Для ABL `abl/tools/user_install.py:status_payload` читает pacman, но эта ветка не вызывается без объявления/скриптов; ошибки pacman также не различались с отсутствием пакета. Конкретный причинный путь ошибочного ABL-статуса на Manjaro не подтверждён хостовым логом.

## Решение L-R1

Лаунчер читает опубликованные признаки установки, не делегируя discovery текущей копии. Это узкое исключение к прежнему устройству E-ADR-004 («лаунчер не знает Docker/pacman»): адаптер наблюдения не владеет развёрткой. Контракт launcher-entry/1 не меняется: его `status` и команды направления остаются (`launcher.py run web status` — делегированный status, а не L-R1 discovery; для наблюдения хоста использовать `launcher.py status`); итоговый launcher-state/1 допускает внутреннее наблюдение `protocol=host-discovery/1`. Управляющий маршрут не выбирается по полученным Docker labels.

Web: `docker ps --all` по точному Compose project, затем узко отформатированный inspect, проверка четырёх сервисов, ожидаемых образов и data/secrets mount names. Все остановлены → stopped; все запущены, все healthcheck healthy, tags совпадают → running; неполная готовность подтверждённого stack → installed. Неоднозначные контейнеры, неполный stack, недоступный Docker, остаточные тома → unknown. Только успешно полученный пустой список и отсутствие обоих известных томов → absent в **активном** Docker context. Порт из gateway 8080/tcp; локальный URL только для running и локального socket/npipe. Не проверяются другие Docker contexts, нестандартные layouts, фактическое открытие UI браузером; healthcheck — наблюдение Docker, не end-to-end гарантия. Сокращённый image revision не выдается за SHA40; метка imageTag сохраняется в JSON. Состояние контрольного процесса 8765 пока не исследуется. Секреты, env контейнеров, полные inspect и содержимое томов не читаются/не выводятся.

ABL: `pacman -Q p2pkanban` (LC_ALL=C), установленная версия из package DB; только точный отрицательный ответ даёт absent, ошибка → unknown. `pgrep` — лишь подсказка о процессе; установка не подменяется выводом о running. AppImage/произвольная ручная установка без пакета не обнаруживаются L-R1. SHA сборки ABL не подтверждается DB; старые квитанции лаунчера не объявляют чужую установку актуальной.

Каталог для отдельного launcher без сети/кеша — локальная копия `assets/ecosystem.json`, с тестом совпадения с корнем. При обновлении карты корня синхронизировать этот asset. `status --offline` не делает GitHub-запросов; Docker CLI использует активный context.

До L-R4 UI не предлагает мутации для чужого/неподтверждённого web. CLI и Qt повторяют проверку перед фактическим выполнением; dry-run, status, doctor, logs не блокируются. Свой checkout допускается только при совпадении Compose config path и значений port/listen/imageTag в локальном state с наблюдением, либо подтверждённом отсутствии установки в локальном context. Это защитное ограничение, не доказательство владения и не межпроцессная блокировка. В частности, deployment после обновления с другим config path или после adopt может быть временно read-only из launcher; это устраняется L-R2/L-R4. Сами bootstrap/pacman не изменены.

## Приёмка B/D (без мутаций)

1. Не запускать bootstrap заново, не останавливать deployment. На Manjaro записать результаты `docker ps -a --filter label=com.docker.compose.project=p2pkanban-bootstrap` и `pacman -Q p2pkanban` (без `docker inspect` полного вывода).
2. Из двух свежих копий, включая UTS, и из standalone launcher (скопировать только `launcher/` во временное место, при проверке standalone задать отдельный `P2PKANBAN_LAUNCHER_HOME`) выполнить `python -B launcher/launcher.py status --json --offline` (для standalone `python -B launcher.py status --json --offline`). Сопоставить строки web/abl: `status.state`, `version`, `url`, `values`; `checkout` вправе отличаться. Сохранить JSON. Не удалять старый deployment root до L-R2.
3. Проверить окно: web «работает» с реальным портом (при healthy stack), ABL «установлено» с pacman-версией, нет предложения повторно установить web из чужой копии. `doctor --offline --json` должен давать те же наблюдения. При выключенном Docker/ошибке доступа — unknown, не absent. Не выключать Docker работающего узла специально ради L-R1.
4. Фактический цикл reboot/delete — только L-R5 после L-R2/L-R3/L-R4. Никакого удаления данных, томов, checkout или нового runtime в этом патче.


## L-R4: управляющий маршрут (2026-12-01)

L-R1 описывает наблюдение, L-R2 — источник управления web, L-R3 — восстановление
control plane. L-R4 разделяет источник и цель в CLI, Qt, status и doctor:

| Приложение / состояние | Цель | Действия |
|---|---|---|
| Web, runtime ready + подтверждённый локальный Docker | `$XDG_DATA_HOME/p2pkanban/web` (fallback `~/.local/share/p2pkanban/web`; Windows `LOCALAPPDATA`) | start --no-build, stop, update из main, rollback, status, doctor, logs, reset с подтверждением |
| Web, после подтверждённого reset, runtime сохранён | тот же runtime | install, status, doctor |
| Web, runtime отсутствует | checkout (L-R1 fence) | первый install при подтверждённом отсутствии; legacy только по L-R1; чужой deployment требует L-R2 |
| Web, runtime pending/повреждён/не совпадает Docker | нет управляющего маршрута | host discovery, открытие подтверждённого healthy URL, диагностика причины |
| ABL, pacman подтверждает пакет | системный пакет | launch, status, remove с подтверждением; update из checkout, если исходники доступны |
| ABL, пакет отсутствует | checkout | install из исходников |
| ABL, pacman неизвестен | нет управляющего маршрута | диагностика, не переустановка |

`managementRoute`, `managementTarget`, `actionBlock` — поля внутреннего launcher-state/1
и doctor. `management.select` строит представление, `runner.action_command` собирает
команду, `guard_action` повторно проверяет маршрут перед CLI/QProcess (и для dry-run).
Команда запускается без shell. Для web marker обязан быть ready, root — каноническим
локальным каталогом с правами L-R2, Docker ID, imageTag, bind и port совпадают со state.
Исторические Docker Compose labels никогда не дают путь для исполнения; они могут
указывать на уже удалённый UTS. Bootstrap runtime сохраняет свой operation lock и
проверки engine/active source. Проверка launcher не является общей транзакцией с Docker;
внешние параллельные мутации Docker не поддерживаются. Для частичного stack или
расхождения state — fail closed. Не удалять lock автоматически.

Встроенные `assets/{web,abl}-entry.json` — снимки известных команд launcher-entry/1;
при изменении направлений синхронизировать их. Они не читаются из произвольного
Docker label, сети или registry. Для web installed убран install; для ABL установленного
нет повторного install. Qt показывает управление независимо от исходников; скачивание
исходников — отдельное действие. Для web update нет требования checkout; для ABL update
остается существующая сборка makepkg из checkout. Независимый ABL adapter проверяет
pacman DB, точный путь `/usr/bin/p2pkanban` в списке файлов пакета, запускает без shell;
remove использует `sudo` (TTY) или `pkexec` и `pacman -R --noconfirm p2pkanban`, не удаляет
профиль. Квитанция прежнего user_install удаляется после успешного remove. AppImage не покрыт.
Это ограниченное расширение E-ADR-004: launcher теперь делегирует жизненный цикл
установленного ABL системному менеджеру пакетов, но не владеет сборкой/развёрткой.
Версия 0.5.2 необходима во всех копиях launcher; уже существующие бинарники/копии
0.5.1 не получают новый код автоматически. Порядок: L-R2 → L-R3 → L-R4.

### B/D: приёмка L-R4 без удаления данных

1. Из полной копии, свежего UTS и standalone-копии launcher 0.5.2 выполнить
   `python -B launcher.py status --offline --json` (путь относительно каталога launcher).
   Для web одинаковый `managementTarget`, `managementRoute=runtime`, `actionBlock=null`;
   для ABL `managementRoute=package`. Отдельные checkout-вердикты могут различаться.
2. Выполнить `python -B launcher.py actions web --json`, `python -B launcher.py actions abl --json`.
   Web не предлагает install для установленного узла, ABL без исходников не предлагает update.
3. Из каждой копии `python -B launcher.py run web stop --dry-run` и
   `python -B launcher.py run web rollback --dry-run`: preview cwd — постоянный runtime,
   не UTS. `python -B launcher.py run abl remove --dry-run`: только план, без sudo/pkexec.
4. В Qt открыть web, ABL; проверить, что stop/start/update/rollback/logs/doctor доступны
   по состоянию web, а ABL launch и remove доступны без checkout. Реальный stop/start
   допустим только в согласованное окно; сверить доску и volumes до/после. Реальный
   remove/reset не нужен для приёмки. Не выполнять его на рабочей БД.
5. Удаление прежних UTS и reboot — L-R5; старые checkout сохранить до завершения приёмки.

A: изолированные тесты (fake Docker/pacman, настоящий Python child из fixture runtime),
полный unittest launcher, проверка доски и архива. B/D не подтверждены этим патчем.

## L-R5 (2026-12-01, launcher 0.5.3)

Аудит выявил конкретный дефект L-R4: `command_stop` в runtime вызывает
`docker compose down --remove-orphans`, а не `compose stop`. Docker удаляет
контейнеры, но оставляет volumes; L-R1 правильно выдаёт unknown для остаточных
томов. L-R4 не различал этот результат и штатную остановку, блокируя start.
L-R5 уточняет unknown → stopped только при одновременном выполнении условий:
пустой project inventory (включая отсутствие init), оба ожидаемых named volumes,
локальный engine, ready marker с совпадающим engine ID, штатно сохранённый
`status=stopped`, валидные port/bind/imageTag, точные Compose labels обоих томов
и доступный Compose файл внутри runtime. При любом расхождении остаётся unknown;
никакой auto-adopt, install или reset. Это не гарантия подлинности содержимого тома.
CLI/status/doctor/Qt и guard используют общий `management.observe_web`. Код runtime
L-R2/L-R3, Docker и ABL изменять или пересобирать не нужно.

Приёмка: [L-R5: пошаговый протокол](L-R5-acceptance.md).
`accept_lr.py` — отдельный, явно запускаемый B-наблюдатель (не автоматический
перезапуск из `devctl`/UTS). A: детерминированные тесты, B/D: Ждёт хоста.
