> План O1, принят координатором для C2; не отчёт о выполненном эксперименте. Диагностический APK code 32 — первый базовый след, дополнительные native/E1 инструменты пока не реализованы.

# O1-E1 — первичный парный эксперимент (план, не исполнен)

Цель: различить 1) JS CPU, 2) delivery/Choreographer/UI wait, 3) suspension/descheduling, 4) storage/bridge, 5) wall-clock artifact. Сначала измерить текущий код, потом менять ровно одну фазу. Один диагностический release APK на том же устройстве Android 12. Не использовать remote JS debugging, development mode, Metro, Expo Go как эквивалент Hermes release. Сборку и commit записать в каждый report; profiler instrumentation отличается от APK 31, поэтому контроль overhead и отдельная маркировка.

## Пара A/B

- A: локальный управляемый Nostr fixture relay (WS через LAN или `adb reverse` при активной отладке). Подготовленная synthetic board, никаких HTTP-запросов к узлу на тестовой ветке. Relay отдаёт фиксированные raw EVENT bytes и EOSE по заданному schedule; два других endpoints либо EOSE empty, либо контролируемая partial/timeout (отдельный сценарий). Время отправки из harness записать по monotonic, не content. Существующий `fetchOne`, verifyCollected, decrypt/authority, journal/replay, persist, настоящий Board screen.
- B: тот же APK, тот же seed/история/режим/keys, те же frame bytes (только subscription envelope ID адаптируется) и schedule, но in-process воспроизведение raw frames на том же обработчике `onmessage` после synthetic open; никакого WS/native socket delivery. Общий parse/filter, дедлайны, EOSE/partial decisions и вся последующая обработка настоящие; B — изоляционная исследовательская ветка, **не C-приёмка и не alternative transport production**. Подача кадров не должна держать один JS loop на весь burst, если A поступает отдельными callback; записать фактическое enqueue/delivery schedule для обеих. Если эквивалентность не достигнута, результаты B остаются отдельным профилем, не causal A/B. Никаких пропусков verify/decrypt/authority. Если B ещё не реализован, начать только A baseline и честно пометить pair blocked.
- В каждой паре восстановить один и тот же изолированный fixture journal, cursor, local snapshot, pending, knownIds, rejectedIds, capabilityEpoch и writer set, включая перезапуск процесса по сценарию. Не сбрасывать реальные данные, не трогать личную доску, ключи или production relay. Для синтетической ветки заводить временный namespace или отдельный applicationId/profile; после прогона удалить только его. Входы и конечная проекция сравниваются внутри теста (snapshot/versions/tombstones/pending/cursor/seen, not just card count). Дайджест синтетической фикстуры может идентифицировать тест, реальный контент/IDs наружу не писать. Пара недействительна при неравном admitted set/результате или при изменении semantics. Порядок AB/BA чередовать; device/battery/thermal/refresh rate одинаковы, фоновые условия фиксированы.
- Начальный сценарий 500 новых small events с 6 карточками, foreground screen on (keep-awake, не полагаться лишь на AppState), окно ≥10 min от открытия, чтобы увидеть задержки типа журнала. 5 пар A/B, затем 0/50/1000 тем же способом, H=0 и H=1000 тёплый, cold start (новый процесс, подготовленный диск) отдельно. p95 только ≥20 пар на сценарий, median paired delta, raw samples, max; при 5 повторах только p50/range/max. Не смешивать p95 разных нагрузок. Если нет stall, отчёт «не воспроизведено при этих условиях», не «исправлено». 500 accepted vs raw distinct tracked, не подгонять числа по полевому логу.
- Нулевая проверка N=0 с 0 raw vs N=0 при 500 known frames: одинаковая новая работа, но разный wire/parse/skip. Отдельно 500 known + 50 fresh, duplicates 1×/3×, 1 large snapshot/checklist vs 500 small at equal bytes, sizes near AsyncStorage documented large record threshold (на disposable profile; explicit failure). Authority proof lengths, invalid cipher/forged alternate same ID, epoch mismatch и local pending/tombstones — отдельные strata, семантика как baseline. Network: controlled LAN fixture, реальные WAN/оператор с достаточным внешним хранением, blocked relay/partial/timeout; не сравнивать LAN/WAN при разных входах. В R0 дополнительно запрет HTTP и состояние автора. Offline no-network case отдельно: не приравнивать zero events к transport failure.

## Независимые часы и трасса (согласовать с O2)

`attempt_id`, run_id, build/commit, trigger, fixture group, phase, seq; `performance.now()` JS для длительности, `Date.now()` лишь UTC корреляция. Native `SystemClock.elapsedRealtimeNanos()` (с deep sleep), `uptimeMillis()` (без deep sleep), `currentThreadTimeMillis()` для текущего потока или Perfetto sched slice суммирование по TID. Записать пары часов в начале/конце и на resume (roundtrip uncertainty), не вычитать JS monotonic из native напрямую. Снять process PID/TID (JS, main, RN bridges, storage workers), activity lifecycle/time, screen interactive, power state, network class, trace dropped/lost count. Thread name зависит от RN/Hermes версии: найти фактический TID по процессу и trace, не хардкодить.

Три канала heartbeat:

1. JS timer existing watchdog 500ms + monotonic gap; отдельный native-emitted ping с seq и JS ACK (если event bridge доставляет), чтобы увидеть исполнение JS вне JS timer. Отдельно emitted/received/acked, не предполагать независимость native bridge от UI.
2. UI main `Choreographer` callback/frame timeline или native Handler main pulse; timestamp только на main. Long gap может быть пропущенным кадром, не обязательно CPU: sched позволяет разделить.
3. Native `HandlerThread` periodic 250/500ms, bounded counters/ring, часы elapsed+uptime и отдельный `sched` trace всей группы потоков; handler не зависит от JS timer или main. Не держать wake lock в native probe: режим keep-awake — явный эксперимент, а не неявное изменение suspend. Если все три не отвечают, external system trace distinguishes deep sleep/freezer/runnable starvation. Потеря trace/permission = неизвестно, а не H3 PASS.

Phase spans (begin/end/abort with counts + wall monotonic): cache.read, cache.commit, first-frame, flush, lock.wait, journal.read native/parse JS, knownIds, per-relay native open/send/recv/close, JS onmessage parse/filter, EOSE/partial/timeout, dedup/group, verify CPU and yields, ring.lookup, decrypt/parse, authority, merge, stringify, native persist enqueue/ack, project1, cursor, recover/project2, prune/queue, snapshot persist, React state commit, native visible frame, input/tap/back latency. Existing code logs fetch settled before verify; do not treat as end-to-end. Use `begin/end` around await plus per-item aggregate CPU/wall, max single item, slice count/yield wait, avoid trace per event by default. Need counts raw/matched/known/unique groups/variants/verified/decrypted/rejected authority/fresh/applied, bytes total/max, H/queue/card counts, abort/partial. JS active time != elapsed time in async span. For snapshot persist ack don't claim fsync/durability beyond API semantics. React layout effect with attempt_id measures commit, not visual frame; measure actual rendered frame via native marker/frame timeline and synthetic UI check. Hermes CPU sampling/profilable release where supported; record if build support absent, don't infer stack samples from timer.

**Privacy/overhead:** trace type enum, local random attempt_id, counts, timing, phase, status only; no boardTag, URLs, public/secret keys, event IDs, card text/ciphertext, token, raw payload. Bounded buffer e.g. 512 attempt summaries and heartbeat histogram/max with dropped count (proposal, tune after baseline). Do not log each frame or write AsyncStorage at each phase; flush once after run/explicit export. Existing O2 journal schema canonical; native timestamps correlate to it via seq and attempt_id. Perfetto can expose process metadata/system context; use isolated synthetic profile, review before sharing, no raw personal logcat or full dumpsys in shared artifacts. Compare diagnostics enabled/disabled in same fixture before interpreting performance; report overhead, never assert zero. If watchdog black box contention suspected, next pair changes only debug flag/diagnostic writes on disposable build, retains measurement channel and same production sync.

## System collection / positive controls

On test phone, host with ADB:

```sh
adb devices -l
adb shell pidof dev.p2pkanban.mobile
adb shell perfetto --help
adb shell atrace --list_categories
# collect only if data sources are available; UI profiling support is device/build dependent
```

Proposed Perfetto config (not executed here; use a device that supports these tracepoints):

```text
buffers { size_kb: 131072 fill_policy: RING_BUFFER }
data_sources { config { name: "linux.ftrace" ftrace_config {
  ftrace_events: "sched/sched_switch"
  ftrace_events: "sched/sched_waking"
  ftrace_events: "power/suspend_resume"
  atrace_categories: "gfx"
  atrace_categories: "view"
  atrace_categories: "am"
  atrace_apps: "dev.p2pkanban.mobile"
} } }
data_sources { config { name: "linux.process_stats" process_stats_config { scan_all_processes_on_start: true } } }
duration_ms: 600000
write_into_file: true
file_write_period_ms: 2500
max_file_size_bytes: 536870912
```

Save as local `o1-perfetto.pbtxt`; `adb push … /data/local/tmp/o1-perfetto.pbtxt`; run in dedicated terminal `adb shell perfetto --txt -c /data/local/tmp/o1-perfetto.pbtxt -o /data/misc/perfetto-traces/o1.perfetto-trace`; after completion `adb pull /data/misc/perfetto-traces/o1.perfetto-trace`. Use actual package for isolated app variant. Check supported config fields/tracepoints before run; if unavailable record missing source and fallback to supported sched/atrace/clock data; no root required in plan, no security settings bypass. Buffer overrun/truncated trace → unclassifiable span, not proof of no scheduling. Use timestamped native screen/lifecycle state, optionally `dumpsys gfxinfo <test-package> framestats` for frame timing; coarse summaries not evidence of each gap. Full trace must cover gap start/end; adjust buffer/file cap/duration if needed. No background promises. This is a proposed host command, not a delivered native module.

Calibration controls in same diagnostic APK, on synthetic screen ONLY, explicitly opt in, not production:

- JS busy loop 250ms/1200ms while main/native pulse runs, no crypto; expected JS timer/ACK gap, JS TID Running, main possibly continues native frames. Never generate multi-minute intentional stalls; 1.2s below watchdog 1.5s threshold, use independent probe; 2s control if needed.
- UI/main test short 200–500ms blocking or delayed frame callback (debug-only small controlled code, avoid ANR); expected UI/frame gap, independent native heartbeat continues; JS event/timer delivery may differ. Do not equate delayed main callback with blocked main unless trace shows.
- Background/screen off (D) for 30s and foreground; log native lifecycle and elapsed vs uptime. If actual deep sleep absent, this is background control only, not suspend evidence. Real Doze/sleep separate device action with owner, no forced change global power config. Independent system trace: suspend_resume may not be exposed; if unavailable H3 remains open.
- Same scheduling measurements with 0 events and no WS. Test wall time delta (don't alter user's clock; compare two clocks, optional isolated emulator fake wall time).

Classification per gap (mixed allowed): JS CPU dominates if JS sched Running overlaps most gap and phase/samples match; UI if native worker alive, main/frame/bridge trace delays explain JS timer/yield and JS CPU low or continues other callbacks; suspension if all process threads absent and system evidence/clock identifies; runnable starvation separately if woken but unscheduled; lock/storage if await spans/worker queue large and measure whether actual scheduler paused; wall-clock jump if independent monotonic intervals disagree. No hard percentage threshold before calibration; record numerator/denominator and uncertainty. Pure JS await with normal heartbeats = sync latency, not freeze. `unknown` is valid and required if trace incomplete.

## Gate

For each valid pair: `cache_first_frame_ms`, `pull_done_ms`, `updated_frame_ms`, `input_latency_ms`, `max_js_excess_gap_ms`, `max_main_frame_gap_ms`, `max_native_gap_ms`, per-phase p50/p95/max with n, CPU thread ms and states, bytes/counts. Prelim C1 foreground no suspension: no heartbeat gap >1s in control; exact budget after baseline. Distinguish end-to-end completion vs responsiveness. If >1s reproduces, first classify with time evidence and select one smallest patch. For future performance patch use paired same-frame comparison before/after, exact equality of admitted events/snapshot/versions/tombstones/pending/cursor, no regressions in local-first tap/back, cancellation, retry, crash recovery. Prefer eliminating duplicated work only if equivalence and serialized concurrency proved (O4); otherwise don't change it. New debt: single-item crypto and unsliced grouping can exceed budget; don't assume `setTimeout(0)` fix. No new transport nor new cross-client contract.

Potential changed paths **proposal only**, after O2/O1 coordination: `mobile/src/features/roaming/nostrRelay.ts`, `service.ts`, `journal.ts`, `mobile/src/features/localFirst/useLocalBoard.ts`, `repository.ts`, `mobile/src/shared/lib/uiBudget.ts`, `stallWatch.ts`, `mobile/src/shared/debug/` (bounded trace consumer), existing `mobile/src/features/acceptance/` for fixture/profile if owner agrees, diagnostic native module under `mobile/android/app/src/main/java/dev/p2pkanban/mobile/` only if native evidence not obtainable via Perfetto alone; `mobile/scripts/` for reproducible A; board + mobile vendor and tests via coordinator. Do not change `merge.ts` or shared contracts in this experiment. Native module/fixture path names TBD; not created, no new dependencies. Stage 1 minimal O2 trace, stage 2 only if needed native clocks/control, stage 3 chosen optimization with A/B. B UTS checks build/provenance and real host; C existing acceptance path actual client/device (WS→replay isolated B is diagnostic, not C); D physical switch network/sleep. Atlas can display phase latency on per-node timeline only when real attempt trace provides it.
