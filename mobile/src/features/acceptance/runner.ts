// Runs the steps of the «Проверка приёмки» button one after another.
// A step that throws is a FAIL with the error text; a step whose prerequisite
// did not pass is a SKIP that names it, so one broken thing does not hide the rest.
import { ApiError } from '../../shared/api/client';
import type { StepResult, StepStatus } from './report';

export interface StepOutcome {
  status: StepStatus;
  detail?: string;
}

export interface StepDefinition<Ctx> {
  id: string;
  phase: string;
  title: string;
  covers?: string[];
  /** Ids of steps that must have passed (PASS, WARN or INFO) before this one runs. */
  needs?: string[];
  manual?: boolean;
  run: (ctx: Ctx) => Promise<StepOutcome | string | void>;
}

export const pass = (detail = ''): StepOutcome => ({ status: 'PASS', detail });
export const warn = (detail: string): StepOutcome => ({ status: 'WARN', detail });
export const fail = (detail: string): StepOutcome => ({ status: 'FAIL', detail });
export const info = (detail: string): StepOutcome => ({ status: 'INFO', detail });
export const skip = (detail: string): StepOutcome => ({ status: 'SKIP', detail });

/** An assertion inside a step: throws, and the runner turns it into FAIL. */
export function expectThat(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export function describeError(error: unknown): string {
  if (error instanceof ApiError) {
    const http = error.http ? `${error.http.method} ${error.http.path} → ${error.status || 'нет ответа'}` : `HTTP ${error.status}`;
    return `${error.message} (${http}${error.code ? `, ${error.code}` : ''})`;
  }
  return error instanceof Error ? error.message : String(error);
}

const OK: StepStatus[] = ['PASS', 'WARN', 'INFO'];

export async function runSteps<Ctx>(
  steps: StepDefinition<Ctx>[],
  ctx: Ctx,
  options: { stepMs?: number; onStart?: (id: string, title: string) => void; onInterrupt?: () => void; onStep?: (result: StepResult, index: number) => void; signal?: AbortSignal; now?: () => number } = {},
): Promise<StepResult[]> {
  const now = options.now ?? (() => Date.now());
  const results: StepResult[] = [];
  const statusOf = new Map<string, StepStatus>();
  let stopped = false;
  for (const [index, step] of steps.entries()) {
    const started = now();
    let outcome: StepOutcome;
    const blocked = (step.needs ?? []).find((id) => !OK.includes(statusOf.get(id) ?? 'SKIP'));
    if (stopped) {
      outcome = skip('прогон прерван');
    } else if (options.signal?.aborted) {
      stopped = true;
      outcome = fail('Прогон остановлен до завершения. Результат неполный.');
    } else if (blocked) {
      const title = steps.find((candidate) => candidate.id === blocked)?.title ?? blocked;
      outcome = skip(`не выполнено: не прошёл шаг «${title}»`);
    } else {
      options.onStart?.(step.id, step.title);
      const budget = options.stepMs ?? 150_000;
      let timer: ReturnType<typeof setTimeout> | undefined;
      let cancel = () => {};
      const interrupt = new Promise<never>((_, reject) => {
        const halt = (reason: string) => {
          stopped = true;
          reject(new Error(reason + '. Прогон неполный. Запрос мог выполниться, тестовые доски могли остаться.'));
        };
        cancel = () => halt('Остановлено пользователем');
        options.signal?.addEventListener('abort', cancel, {once:true});
        if (!step.manual) timer = setTimeout(() => halt('Шаг не завершён за ' + budget / 1000 + ' с'), budget);
      });
      try {
        const value = await Promise.race([interrupt, step.run(ctx)]);
        outcome = typeof value === 'string' ? pass(value) : value ?? pass();
      } catch (error) {
        outcome = fail(describeError(error));
      } finally {
        if (timer !== undefined) clearTimeout(timer);
        options.signal?.removeEventListener('abort', cancel);
        if (stopped) options.onInterrupt?.();
      }
    }
    const result: StepResult = {
      id: step.id,
      phase: step.phase,
      title: step.title,
      status: outcome.status,
      covers: step.covers ?? [],
      detail: outcome.detail ?? '',
      ms: Math.max(0, Math.round(now() - started)),
    };
    statusOf.set(step.id, result.status);
    results.push(result);
    options.onStep?.(result, index);
  }
  return results;
}
