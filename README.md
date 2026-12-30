# p2pKanban

Планируйте задачи на доске с колонками, карточками и чек-листами. Для первой пробы на компьютере достаточно браузера и Python 3.11+.

![Первая доска в браузере](docs/ecosystem/v4/pwa-r104.png)

## Попробовать на одном устройстве

1. На GitHub нажмите **Code → Download ZIP**. Распакуйте архив и откройте терминал в папке с этим README. Если вы работаете с devctl, используйте расходуемую копию.
2. Запустите `python3 -B pwa/start.py` (Windows — `py -3 -B pwa/start.py`).
3. Откройте [localhost:8796](http://localhost:8796/). На «Первой доске» создайте карточку и перенесите её в «В работе». Дождитесь «Офлайн готов». Теперь сервер можно остановить сочетанием Ctrl+C.

Продолжайте по тому же адресу в том же профиле браузера. Очистка данных сайта удалит локальную доску. [Хранение данных и установка PWA на телефон](pwa/README.md).

## Работать на нескольких устройствах

Создайте общую доску в [Web](web/README.md) на компьютере с Docker. Подключите устройство к кольцу по QR. Перенос уже созданной локальной доски в кольцо пока недоступен. Обмен между устройствами ещё проверяется. Сохраните отдельную копию важных данных.

Для Android есть [приложение APK](mobile/README.md), для Arch Linux — [настольное приложение](abl/README.md). [Лаунчер](launcher/README.md) поможет проверить окружение и выбрать доступный способ установки.

## Разработка экосистемы

[Первая волна правок и приёмка](docs/ecosystem/v4/wave-1.md)

**v4 · 30 декабря 2026 года.** [Пересмотр задач и N3](docs/ecosystem/v4/n3.md) · [Отчёт перехода](docs/ecosystem/v4/opening.md) · [Рабочая очередь](docs/ecosystem/v4/README.md) · [Доска проекта](board/README.md). До выбора архитектуры проверяем сходимость и доставку по отдельности.

Один репозиторий, восемь самостоятельных направлений. Снаружи это одно место,
где живёт весь канбан; внутри каждое направление остаётся собой: со своим
стеком, своими командами, своей документацией и своей философией.

| Каталог | Направление | Что это | Запуск в рабочей копии |
|---|---|---|---|
| [`web/`](web/README.md) | web | Self-hosted узел: React/Vite + Rust/Axum + PostgreSQL в Docker | `cd web && python bootstrap.py` |
| [`network/`](network/README.md) | Network | Движок, эталон r87, L0–L6 и [N3](network/N3.md) | `cd network && python -B lab.py serve --open` |
| [`pwa/`](pwa/README.md) | PWA | Браузерная реплика с автономным журналом | `cd pwa && python -B start.py --usb` |
| [`mobile/`](mobile/README.md) | Android | React Native/Expo-клиент, local-first + Nostr roaming | [Lab ARM64](docs/ecosystem/rn-apk.md) или [expo.dev](https://expo.dev/), профиль `preview` |
| [`abl/`](abl/README.md) | Arch-based Linux | Нативный Tauri 2 + Rust + SQLite клиент без Docker | `cd abl && python3 -B tools/uts_verify.py` |
| [`rn-apk/`](docs/ecosystem/rn-apk.md) | rn-apk P16 | Сборщик Android Lab на Linux x86_64 | `python -B tools/ecosystem/lab.py build` |
| [`devctl/`](devctl/README.md) | devctl | Конвейер zip-патчей для всех направлений | `python3 devctl/devctl.py self install` |
| [`launcher/`](launcher/README.md) | launcher | Лаунчер экосистемы: витрина приложений, установка, обновление и сверка с `main` своими командами направлений ([E-ADR-004](docs/ecosystem/adr/E-ADR-004-ecosystem-launcher.md)) | `sh launcher/install.sh` (Windows: `launcher\install.bat`), затем `python launcher/launcher.py` |

Команды из таблицы запускают из корня расходуемой копии. В чистовом
workspace применяют патчи через devctl. Для сборок и служб используют
UserTestSpace или отдельный стенд, для постоянной установки — runtime.

## Взять только одно направление

Скачивать всё не обязательно. Например, только Linux-клиент:

```bash
git clone --filter=blob:none --sparse https://github.com/Pacifica123/p2pKanban-ecosystem.git p2pkanban
cd p2pkanban
git sparse-checkout set abl
cd abl
```

Так же работает `web`, `mobile` или любой их набор (`git sparse-checkout set web mobile`).
Удобную выборочную и настраиваемую установку берёт на себя [лаунчер](launcher/README.md)
(отдельное направление, [E-ADR-004](docs/ecosystem/adr/E-ADR-004-ecosystem-launcher.md));
приёмка лаунчера — на [доске](board/board.json) в списке «Ждёт хоста · лаунчер» карточки «полезности».

## Что лежит в корне

| Путь | Назначение |
|---|---|
| [`docs/ecosystem/`](docs/ecosystem/README.md) | Метадокументация: принципы координации, границы, devctl, разработка, путь интеграции, критерии успеха |
| [`board/board.json`](board/README.md) | Самоприменимая доска экосистемы: импортируется в сам p2pKanban и обновляется каждым патчем |
| [`ecosystem.json`](ecosystem.json) | Машиночитаемая карта направлений |
| [`tools/ecosystem/`](tools/ecosystem/check_board.py) | Проверка доски и карты направлений; [общий тестер приёмки UTS](docs/ecosystem/uts.md) |
| [`AGENTS.md`](AGENTS.md) | Короткие правила для нейросети, готовящей патч |
| `.devctl/workspace.json` | Корень как devctl-workspace: один поток патчей на всю экосистему |

## Главное правило разработки

Каждый патч обновляет `board/board.json`. Без этого патч не считается готовым:
проверка `python -B tools/ecosystem/check_board.py --require-changed` его
остановит. Подробности — [docs/ecosystem/development.md](docs/ecosystem/development.md).

## Приёмка на хосте

Исходники в репозитории — ещё не принятое. Приёмку на машине владельца
запускают из корня расходуемой копии в `UserTestSpace`:

```bash
python3 -B tools/ecosystem/uts.py
```

Она проверяет все направления, даёт каждому PASS или FAIL, считает общую
готовность и показывает, если на хосте или телефоне стоит не та версия.
Логи — в `.uts/` папкой и таким же zip. Подробности —
[docs/ecosystem/uts.md](docs/ecosystem/uts.md).

[r106 · диагностика обмена, целостность Web и состояние доски](docs/ecosystem/v4/r106.md)
