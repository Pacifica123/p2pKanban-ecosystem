# L-R5: комплексная приёмка независимости установки от checkout

2026-12-01. Требуется Manjaro/Arch, launcher 0.5.3, L-R2 ready, активированная
служба L-R3 и установленный pacman-пакет ABL. Не требуется сборка web/ABL/APK.
Предыдущие патчи приняты по условию владельца; отчётов живого хоста пока нет.

## Что проверяет B

| Этап | Обязательное наблюдение | Инвариант |
|---|---|---|
| before | две разные UTS-копии и standalone с чистыми отдельными registry | web running, один runtime; ABL installed, пакетный маршрут; CLI status/actions/doctor/dry-run согласованы |
| switched | старого пути нет, новая копия + standalone | те же контейнеры, image IDs, daemon, volumes, PG cluster, тестовая карточка |
| rebooted | обоих путей нет, новый Linux boot_id | тот же deployment, control plane активен/current без запуска bootstrap вручную |
| stopped | настоящий stop через standalone launcher | пустой Compose inventory, те же volumes, runtime stopped, supervisor не восстанавливает control plane |
| restarted | настоящий start через standalone launcher | новые container IDs, прежние image IDs/volumes/PG cluster/карточка, тот же release history, восстановлен control plane |

На каждом этапе подтверждаются runtime target, ABL package/version/executable SHA256,
release metadata и ссылки на файлы релизов/backup. Rollback dry-run выполняется только
при наличии подходящей записи истории; отсутствие истории не является PASS для
rollback. Update dry-run не выполняется: он скачивает source main. Реальное обновление,
rollback, reset и удаление ABL не входят в этот тест; они меняют рабочую установку.
SQL выполняется через `docker exec` в подтверждённом Postgres, `BEGIN READ ONLY`;
`pg_control_system()` и ровно одна активная тестовая карточка. Не записываются SQL-дампы,
ключи, env, полный Docker inspect, тексты рабочих карточек, session token, журналы приложения.
В отчёте остаются локальные пути, boot/engine/container/image IDs, версия пакета, метаданные
томов, PostgreSQL system identifier и digest идентификаторов тестовой карточки.
Отчёты приватные 0700/0600; перед передачей можно скрыть локальные пути, если не нужны.

## Подготовка (D)

1. Применить L-R5 через devctl; проверить, что есть **проверенная** резервная копия
   PostgreSQL и данных ABL вне UTS. Этот тест сам backup не создаёт и восстановление
   из backup не проверяет. Остановить параллельные обновления и операции с Docker,
   не менять тестовую карточку на других устройствах, согласовать короткое окно простоя.
2. Создать две разные UTS-копии с launcher 0.5.3. Если прежний deployment root L-R2
   ещё существует внутри UserTestSpace, одна из них должна содержать этот путь;
   допускается обновить только каталог launcher в такой копии после сохранения его
   прежнего содержимого. Не изменять web runtime или legacy state. Если старый root
   уже исчез/был вне UTS, эксперимент не может доказать его историческое удаление.
3. Из актуальной копии launcher 0.5.3 скопировать **только** каталог `launcher/`
   в новое отдельное место вне checkout и UserTestSpace. Например (из корня проекта):

   ```bash
   # Использовать новые, ещё не существующие пути; не перезаписывать старые копии.
   test ! -e "$HOME/lr5-launcher" && cp -a launcher "$HOME/lr5-launcher"
   cd "$HOME/lr5-launcher"
   python -B accept_lr.py --help
   ```

   Не использовать symlink на checkout. Служба L-R3 должна быть включена ранее
   (`control_autostart.py status --require-ready`), Docker — настроен на автозапуск.
   Встроенный наблюдатель не устанавливает эти компоненты автоматически.
4. Сгенерировать UUID (`python -c 'import uuid; print(uuid.uuid4())'`). В отдельной
   **тестовой** доске web создать карточку с заголовком `LR5-<UUID>` (без угловых
   скобок). Убедиться, что она открывается в браузере и существует ровно один раз.
   В ABL открыть тестовую/существующую доску, запомнить наблюдаемую контрольную
   карточку; данные ABL не читаются напрямую. Не менять эти карточки до конца теста.

## Пять наблюдений

Выполнять под владельцем runtime (не sudo), без изменения XDG_DATA_HOME и Docker
context между шагами. Указать собственные абсолютные пути вместо примеров.
`SESSION` должен быть новым каталогом вне UTS, runtime и standalone.

```bash
cd "$HOME/lr5-launcher"
SESSION="$HOME/lr5-report-01"
OLD="/absolute/path/UserTestSpace/old-copy"
NEW="/absolute/path/UserTestSpace/new-copy"
CANARY="UUID-который-использован-в-заголовке"
python -B accept_lr.py before --session "$SESSION" --old-uts "$OLD" --new-uts "$NEW" --canary "$CANARY"
```

При PASS: закрыть окна старого launcher, убрать **только** каталог OLD из UTS
(предпочтительно перенести в отдельный карантин вне UTS для отката; проверить путь,
не удалять workspace, runtime, тома, резервные копии или весь UserTestSpace).
Смена checkout подтверждается исчезновением оригинального пути, а не уничтожением
его байтов. Из standalone выполнить:

```bash
python -B accept_lr.py switched --session "$SESSION"
```

При PASS: закрыть окна NEW, так же убрать NEW. Теперь перезагрузить ОС обычным
способом. После входа **не запускать** bootstrap, launcher start, Docker Compose,
control_autostart enable, adopt-running или любые средства ремонта; иначе
автовосстановление не доказано. Дождаться нормальной готовности Docker и службы,
открыть терминал и выполнить только:

```bash
cd "$HOME/lr5-launcher"
SESSION="$HOME/lr5-report-01"
python -B accept_lr.py rebooted --session "$SESSION"
```

При PASS: это подтверждает независимость от двух удалённых путей и другой boot_id.
Открыть Qt launcher из standalone (использовать новый launcher home, если нужен
чистый registry; GUI требует свой PySide6 или системный Python с PySide6). Проверить
карточки web/ABL, открыть web в браузере и запустить ABL. Проверить тестовые данные
под настоящим аккаунтом. Закрыть окна, чтобы не было конкурирующих действий.

Только при согласованном простое — штатный stop/start (не reset):

```bash
# Чистый registry исключает старые сохранённые port/listen из другой копии.
export P2PKANBAN_LAUNCHER_HOME="$HOME/lr5-cli-home"
python -B launcher.py run web stop
python -B accept_lr.py stopped --session "$SESSION"
# Только если stopped PASS; текущие port/listen будут прочитаны из runtime state.
python -B launcher.py run web start
python -B accept_lr.py restarted --session "$SESSION"
```

Если supervisor ещё не готов после start, повторить только наблюдение `restarted`,
не повторять start. Если `stopped` FAIL, **не оставлять узел остановленным надолго**:
проверить причину, при необходимости после ручной сверки daemon/runtime запустить
`python -B "$XDG_DATA_HOME/p2pkanban/web/bootstrap.py" start --no-open --no-build`
(если XDG_DATA_HOME не задан, вместо него `$HOME/.local/share`). Это аварийный обход,
не PASS для launcher. Не выполнять reset, не удалять lock, не пересоздавать тома.
Если rebooted FAIL, зафиксировать ошибку и сначала восстановить рабочий узел;
ручной запуск control plane обесценивает этот reboot-прогон. Новый тест — новая session.

После restarted: вновь открыть web и ABL в standalone GUI, проверить вход и те же
контрольные карточки. Удалять карантинные копии можно после проверки независимой
резервной копии и подтверждения владельца. Тестовую карточку можно удалить в UI.

## Вердикт и возврат координатору

- A: unittest launcher (включая модель compose down и отрицательные переходы).
- B: пять JSON `before.json`, `switched.json`, `rebooted.json`, `stopped.json`,
  `restarted.json` в SESSION. Наблюдатель запускается на хосте отдельно от `uts.py`,
  так как между стадиями происходит reboot. `FAIL/OPEN` не создаёт PASS-файл;
  ошибку сохранить из stderr. Успех файла не означает, что весь lifecycle принят.
- C: новой кнопки приёмки в web/ABL нет. Не подменять проверку пользовательского
  аккаунта наличием контейнера, healthz, пакета или SQL-маркера.
- D: подтвердить действия с путями и reboot без ремонта, открытие GUI, web и ABL,
  доступность контрольных карточек до/после, ручное решение об удалении карантина.
  Записать `PASS/FAIL/OPEN` по каждому пункту и все вмешательства между этапами.

Проверка одной тестовой карточки и PG system identifier не доказывает сохранность
каждой строки, секретов, Nostr/синхронизации, всех данных ABL или восстановимость backup.
Не запускается real update/rollback/remove/reset. Отсутствие вмешательства в промежутках
— условие D, не доказуемо по boot_id. Отчёт не изменяет board; координатор после
получения B/D-доказательств решает, какие карточки закрывать.
