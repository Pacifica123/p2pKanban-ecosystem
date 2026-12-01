# C2 — задания после применения C1

Вход каждого чата: новый post-срез, HEAD/r, UUID из plan-map, AGENTS.md, [решение C1](c1-decision.md). Возвращать проверенные факты, changed paths/base SHA256, A/B/C/D, блокер, результат/патч без самоприменения. Не менять board из старого среза. Порядок приоритетов — не глобальная блокировка других фронтов.

## O4 / W1 — web-first recovery (главный блокирующий технический вопрос)

Не накладывать O4 mobile candidate. Воспроизвести второй baseline той же replica на настоящей PostgreSQL (unique replica_seq), S0/S1/L, tombstone без строки, parent/column guard. Выделить независимый fix identity/seq, если доказан. Проверить value/stamp producer coherence на web и mobile; специфицировать scoped typed coverage и legacy fallback; сравнить additive marker с negotiated version, mixed versions, same-stamp different-value. Вернуть минимальное решение/spec и executable vectors, отдельно готовый web patch только после фиксации совместимости. Не менять transport. Если нет PostgreSQL — тест и статический контрпример, не PASS.

## O1 / E1 — разделить паузы

Принять новый trace из O2 и реальный лог APK code 32 + SHA (если сборка прошла). Сначала попытка без изменения семантики: 0/50/500/1000 событий, холодный/тёплый, известный эталон, debug on/off. Затем одинаковые подписанные кадры через WS и локальную подачу в тот же обработчик, AB/BA, Perfetto/Android scheduling и monotonic native vs JS clocks, положительные контроли. Различить real compute, blocked/native scheduling, suspend. Не обвинять HTTP/GC по корреляции. Подробный [E1](c2-o1-android-experiment.md). Независимо [A18 release](c2-o1-abl-a18.md) на Manjaro, без подгонки thresholds. Вернуть измерения, p50/p95,n, phase costs, CPU, байты и конкретный следующий минимальный patch только после причинного различения.

## O2 / I3 / R0 — потребитель структурной трассы

Изучить схему и свежий экспорт code 32. Проверить schema, phase funnel, partial vs EOSE, canceled/unfinished, dropped tail, debug off, SHA, overhead, React effect ≠ native paint. Прототип разборщика attempt_id, R0 связывает trace и эталон покрытия, UTS принимает структурный probe; I3 показывает последнюю подтверждённую фазу и unknown, не вычисляет global freshness из EOSE. Не внедрять второй журнал или внешний CDN. Если поле не измерено — неизвестно. Не менять reducer. O2 закрывается только по собственному критерию.

## O3 — oracle, а не декларация

Проверить предложение W1 на I-route/I-conv/I-recovery. Сформировать конечные векторы route equivalence, authority/epoch, pending rotation, coverage, same-stamp conflict. Обязательные негативные примеры из [O3-01…10](c1-oracles.md), различать browser projection и replica. Не дублировать O4 implementation; результаты — oracle и review.

## Независимый фронт T и продукт

Учебники: выполнить пилоты T3/T1 (глоссарий и путь первого патча), проверить методологию. После освобождения слота M4/M2: один малый UX-патч, явная B/C/D приёмка, не трогать roaming. Интеграции I1/I2 возможны отдельно после выбора слота. 
