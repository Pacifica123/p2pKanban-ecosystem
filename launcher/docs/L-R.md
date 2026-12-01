# L-R: независимость установки от копии исходников

2026-12-01. L-R1, версия launcher 0.5.1. Реализация A; приёмка B/D открыта.

| Этап | Задача | Состояние |
|---|---|---|
| L-R1 | Обнаружение фактических установок web и ABL независимо от checkout | A: реализовано; B/D: ждёт хоста |
| L-R2 | Постоянный runtime web и безопасный перенос существующего deployment | не начат |
| L-R3 | Автоматическое восстановление control plane после перезагрузки | не начат |
| L-R4 | Управление установленными приложениями из любого экземпляра launcher | не начат |
| L-R5 | Приёмка после смены и удаления UserTestSpace-копий, перезагрузки ОС | не начат |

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
