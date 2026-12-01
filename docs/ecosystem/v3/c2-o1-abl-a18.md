> План O1, принят координатором для C2; не отчёт о выполненном эксперименте. Диагностический APK code 32 — первый базовый след, дополнительные native/E1 инструменты пока не реализованы.

# ABL A18 — независимый слот O1

Проверено в исходниках `abl/docs/A18_PERFORMANCE_POWER_ROLLING.md`, `abl/tools/{a18_common,a18_host_budget_probe,a18_host_chaos_probe,a18_rolling_canary,check_a18}.py`, `abl/packaging/budgets/a18-budgets.json`, UTS plan. Выполнено `python -B abl/tools/check_a18.py`: PASS для budgets contract, rolling canary, stub process-tree plumbing, UTS wiring. Это A, не реальный release. Ни cargo, ни реальный бинарник, ни Arch graphical session в этой среде недоступны. Цифр release нет.

На r76 карточка A18 «Ждёт хоста»; отдельная «abl: в простое без сети или без D-Bus 12% CPU и 194 пробуждения в секунду» в «Обдумать». 11–12% CPU и 194/s — исторический debug-отчёт UTS r8/520e41c, пересказ на доске (сырого отчёта в срезе нет). В текущем `a18-budgets.json` release idle CPU ≤1% одного ядра, wakeups proxy ≤50/s; debugAllowance cpu×3 даёт 3% и 150/s. Это proposed, не утверждённые budgets. Нормальный idle и bus-gone/offline-netns — разные сценарии; не сравнивать 12% в хаосе с idle invariant как доказанный FAIL принятого release. `idleInetSockets=0`, `processesAfterExit=0` — всегда enforced в соответствующих budget checks. `runtime` startup settle — proxy (WebKitWebProcess появился, CPU <5% 0.5s), не фактически видимый первый кадр. `idleWakeupsPerSecond` = сумма переключений контекста потоков / s, не wakeups железа. `idlePssMiB` — Pss дерева из smaps_rollup.

## Воспроизведение на реальном ноутбуке (B + D)

Запускать из актуального дерева `abl/` с штатной сборкой фронта и Cargo cache; `--offline` не отменять автоматически, если кэш неполон — оформить blocker, затем установить зависимости по обычной UTS-процедуре. Не использовать debug вместо release. Не запускать на пользовательском профиле: инструменты сами создают временные XDG. Сохранять отдельные каталоги каждого прогона и питания, иначе логи могут перезаписываться.

```bash
# из abl/ на Arch/Manjaro, действующая графическая сессия
npm ci
npm run build
cargo build --release --locked --offline --manifest-path src-tauri/Cargo.toml
# снять git HEAD, board r, hash бинарника, kernel, WebKit/GTK и питание
sha256sum src-tauri/target/release/p2pkanban-arch-native
python3 -B tools/a18_rolling_canary.py snapshot
# Для каждой пары AC/BATTERY отдельный каталог. Подставить LABEL=ac-01 или battery-01
LABEL=ac-01
OUT="$HOME/a18-o1/$LABEL"
mkdir -p "$OUT"
python3 -B tools/a18_host_budget_probe.py all --profile release --report "$OUT/a18-release-budgets.json"
python3 -B tools/a18_host_chaos_probe.py --profile release --report "$OUT/a18-release-chaos.json"
```

Сначала одна пара AC/батарея и обе группы runtime: empty/fixture (10k cards, 100k pending local changes). Затем 5 пар с чередованием AC/BATTERY по возможности; для p95 ≥20 на одно условие. Одинаковая версия, монитор/refresh rate, screen brightness, session compositor, power profile, фоновые программы, температура, одинаковый idle window 30s. Физически переключить питание (D), стабилизировать частоты/температуру, записать состояние, не менять системные power settings без владельца. Сначала не использовать `--enforce`: proposed overruns записываются, инварианты проверяются. `--enforce` после согласования порогов/ADR. `chaos` включает SIGSTOP/SIGCONT, hard kill, instance storm, fake missing bus и isolated netns только временных процессов; `offline-netns unavailable` не PASS даже если overall PASS. `freeze-thaw` не реальный systemctl suspend. Последний отдельно D с правкой до сна и doctor/recovery после, по A18 docs.

## Если 12%/194 сохранятся

1. Повторить `runtime` и chaos release. В коде `bus_gone`, `offline_netns` idle window только 5s, в JSON возвращается CPU, но wakeups per second не возвращаются. Поэтому нельзя заявить профиль wakeups в хаосе по текущему отчёту. Сначала малый instrumentation proposal вернуть `idleWakeupsPerSecond`, `idlePssMiB`, `idleInetSockets` и raw per-process/thread deltas (bounded, без command lines/secrets), с 30s window как у runtime; не менять pass/fail критерии. Proposed paths: `abl/tools/a18_host_chaos_probe.py`, `abl/tools/a18_common.py` (если per-thread delta требует), `abl/tools/check_a18.py` + docs, корневая доска/vendor abl по devctl. Отдельный патч только по факту release anomaly, сейчас changed paths [].
2. Сравнить tree roles main Rust, WebKitWebProcess, WebKitNetworkProcess, renderer и D-Bus. Снять дельты `/proc/<pid>/task/<tid>/stat` utime+stime и status voluntary/nonvoluntary context switches за одинаковый интервал. Использовать текущую `App.idle_window`/tree sampling; если есть `pidstat -t -u -w` — отдельный диагностический сбор. При доступном `perf` без обхода ограничений — sampled CPU stacks на конкретном PID/TID в отдельном 30s прогоне; стоимость profiler измерять отдельно. Подтверждение H: повторяющиеся stack/таймеры соответствуют CPU/thread delta и paired control, а не только высокий wakeups proxy. Не менять production network, D-Bus, compositor или power state глобально.
3. A/B one factor normal session vs isolated missing bus; normal network vs private netns (если разрешено); одинаковое окно и fixture. Если main Rust idle, а WebKit renderer busy — искать polling/animation/compositor в UI; если main/worker CPU в retry loop — проверить backoff/D-Bus/Secret Service; если CPU низкий, а context switches высокие — таймеры, IPC, wakeups proxy и измерительная нагрузка. Не отключать функции вслепую. При подтверждении выбрать маленький patch, проверить с тем же binary profile и budget pair. Calibration не смешивать с Android O1.

B: UTS `host.a18-rolling-canary`, `host.a18-profile-scale`, `runtime.a18-runtime-budgets`, `runtime.a18-chaos`. Generic UTS debug — ориентир. Release gate evidence — JSON и provenance, реальный GUI, питание, valid runs. C: ABL автоматическая кнопка здесь не добавляется. D: battery switch и actual suspend. Gate G только после accepted или ADR deviation, не по static PASS.
