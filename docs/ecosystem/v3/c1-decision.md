# C1 — интеграционное решение 01.12.2026

База r76, HEAD-префикс f2b4804 по именам трёх исследовательских срезов. Координатор восстановил r76 из 942d05e + применённого открывающего патча, сверил SHA-256 всех 10 путей O2/O4 (включая отсутствие трёх новых файлов) и 10 якорей O1. Это не сверка живого Git HEAD. Патч `2026-12-01-mobile-c1-pull-trace` требует HEAD f2b4804 и открывающий patchId; r77. Полные исходные исследования и повторные прогоны — reports/ патча, не новые источники истины о runtime.

## Вердикт

| Фронт | Решение | Незакрытый результат |
|---|---|---|
| O1 | принять 120 Node proxy измерений и план E1; без оптимизации | реальная crypto/Hermes, native/UI, storage, scheduling, suspension, ABL release |
| O2 | интегрировать локальную трассу pull v1; typecheck/Jest обязательны на хосте | реальный APK, trace field, overhead, R0/I3 consumer |
| O3 | принять I-route, I-conv, I-recovery как условные требования, не реализацию | общий oracle HTTP/relay, authority/epoch, тесты покрывающего baseline |
| O4 | принять лабораторный FAIL→PASS, HOLD на runtime | producer value/stamp coherence, web parity/seq, coupled fields, nested tombstones, real queue/restart |

Не менять relay, HTTP, сроки/cursor, проверку прав, reducer, форматы репликации, GC и uiBudget. Не переносить экспериментальный merge.ts/тесты, предполагающие PASS, в рабочее дерево. Исходный recovery probe сохранён, расширенный `mobile/scripts/v3-recovery-matrix-probe.cjs` — лабораторный: на r76 22/47, strict red; на изолированном кандидате 47/47, при этом 4 контрпримера OPEN. Повторный запуск файлового journal probe кандидата PASS (две перезагрузки Node), но не настоящий AsyncStorage/очередь UI. О4-матрица [оси](c1-axes.json), [пары](c1-matrix.csv) — результаты эксперимента на отдельном кандидате, а не утверждение о поставляемом APK. Никакой O1–O4 не закрыт целиком.

## Принятые инварианты

- I-route: для одинакового нормализованного намерения, эквивалентного доказательства полномочий, scope/epoch, базы и политики, LAN/relay не изменяют решение допуска и доменный эффект. Доставка может быть различной. Не обещание равенства произвольных HTTP/relay ответов.
- I-conv: одинаковые допустимые факты, достаточные зависимости и общий детерминированный reducer дают одинаковую проекцию, включая версии, идентичность, tombstones. Не доказывает сохранение всех конкурирующих намерений. Равный stamp при разном value — нарушение согласованности, не правило tie-break.
- I-recovery: покрывающая свёртка + tail эквивалентна полному журналу при фиксированных правах/epoch и совместимости. Покрытие поля = допустимое значение (явный null включительно) + исходный stamp + согласованная материализация + scope/identity/dependencies. Envelope snapshot clock не версия поля. Для независимого поля — max полного tuple (logicalClock, replicaId, eventId), не время прихода. Card delete-wins, typed tombstones; nested lifecycle отдельно. Отсутствие без доказательства не delete. Неопубликованное намерение сохраняется с исходным ID/body/stamp до разрешения, не переподписывается при rotation автоматически.
- Local commit, ACK relay, durability независимого носителя, coverage, replay и свежесть UI — разные предикаты. EOSE завершает выдачу одного запроса; не доказывает полноту. При partition нельзя гарантировать одновременно доступность и глобальную свежесть/мгновенный отзыв неизвестных прав. Без достаточной сохранившейся копии восстановление невозможно.

## Блокеры выпуска O4 и порядок C2

1. W1: web-first, сначала воспроизвести на реальном PostgreSQL второй distinct baseline той же replica (seq=1 против UNIQUE(replica_id,replica_seq)), cached S0+S1 без D, локальная L, tombstone без card row, parent/column guards. Статические якоря roaming.rs:504–535,1968–2029,2140–2165,2242–2285; migrations 0009/0020/0023. Не менять миграции задним числом. Отдельно доказать производитель value/stamp из одной материализации. `mobile/service.ts publishBoardSnapshot` сейчас может брать snapshot из UI/optimistic state и stamps из journal — доверять legacy pairs для нового cached join нельзя.
2. Согласовать минимальный recovery contract с владельцем: сравнить additive marker+old-reader fallback с отдельной negotiated version. Typed deletion/identity/scope, coherence, conflict diagnostic, coverage и epoch; shared vectors генератором по AGENTS.md. Пока новый wire не утверждён и не реализован. Проверить mixed versions. Web-узлы first, затем mobile coherent producer + gated receiver (старые snapshots лишь legacy seed), затем ABL после R6. Не включать флаг, который может доверять старому producer.
3. M1-recovery (не продуктовый M1): использовать изолированный кандидат только как материал. 47/47 + тест реального producer и same-stamp conflict; move/rank, unknown child tombstones, pending/restart/flush, epoch quarantine отдельными сценариями. Потом реальная сеть и автор offline. ABL live sync не заявлять до R6.
4. O2/O1 идут независимо. O2-pull-trace в APK code 32 (SemVer 2.1.0; SHA сборки обязателен). Сначала полевой повтор cellular с автором offline и известным эталоном; сравнить cache/react_effect, relay outcome, verify/decode/journal/replay/persist, watchdog, lifecycle. `react_effect` — JS observation, не кадр экрана. Потом E1 с одинаковыми подписанными кадрами WS vs локальная подача на тот же обработчик, AB/BA, независимые native clocks/Perfetto, foreground control и положительные контроли JS/UI/suspension. Не выводить причину из времени HTTP/GC и числа 500. ABL A18 release независимо; thresholds не менять по Node.
5. WIP: O4 и учебники сохраняют активные слоты; O2 ждёт B/C/D, O1 готов к следующему исследованию, O3 возвращается к проверке после W1. Не блокировать учебники, M4/M2 и независимые A18 исследованием recovery. При затягивании W1 на два безрезультатных прогона пересмотреть гипотезу/освободить слот с причиной.

## Исходные измерения O1 (Node proxy, не Android)

20 повторов на сценарий, H=0, 6 карточек; crypto/native/render не измерены. p50/p95 в мс. Это время localhost и искусственного журнала, не сетевой профиль телефона.

| N новых | WS localhost | replay | stringify |
|---:|---:|---:|---:|
| 0 | 1.470/7.516 | 0.014/0.029 | 0.008/0.011 |
| 50 | 2.816/4.648 | 0.258/0.429 | 0.125/0.199 |
| 500 | 7.537/12.444 | 0.621/1.639 | 1.340/2.261 |
| 1000 | 13.693/16.171 | 1.010/1.719 | 1.874/3.703 |

Искусственное slicing-сравнение: max heartbeat gap 106.086→17.918 ms, median wall 101.123→114.365 ms; неделимый элемент 1100 ms остаётся неделимым. Не переносить цифры на Hermes. Повторный smoke на интегрированном дереве: 5 повторов на 6 сценариев, assertions PASS, не статистический парный эксперимент. Планы [Android E1](c2-o1-android-experiment.md) и [ABL A18](c2-o1-abl-a18.md); [O3 oracle](c1-oracles.md).

## Связь со следующими задачами

[C2 handoff](c2-handoff.md). Исторический [первый цикл](first-cycle.md) не переписан. Новый runtime контракт не введён; trace v1 — локальная диагностическая схема, не wire. Полный код O4, 47 probes, журнальный probe и Jest-кандидаты не поставляются в runtime; отдельный исходный архив O4 у координатора. Нельзя считать O4 release-ready по синтетическим PASS. Уровень A: изолированные прогоны и static; full tsc/Jest требуют host dependencies. B/C/D OPEN.
