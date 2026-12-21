#!/usr/bin/env bash

# The runner is Bash-specific. If a user explicitly invokes it through zsh/sh,
# restart under Bash before enabling nounset or touching BASH_SOURCE.
if [ -z "${BASH_VERSION:-}" ]; then
  exec bash "$0" "$@"
fi

set -Eeuo pipefail

usage() {
  cat <<'USAGE'
Использование:
  scripts/usertest-acceptance.sh --project /путь/к/react-native-project [параметры]

Параметры:
  --project PATH              React Native проект для acceptance-проверки (обязательно).
  --licenses-from PATH        Один раз импортировать Android SDK licenses перед пересозданием views.
  --bootstrap-artifacts PATH  Каталог с заранее скачанными bootstrap-архивами.
  --with-gates                Повторить fmt/check/clippy/test перед release-сборкой rn-apk.
  --full-build                После Gradle probe продолжить до подписанного APK.
  --output PATH               Каталог результатов. По умолчанию acceptance-results/<timestamp>.
  -h, --help                  Показать эту справку.

Скрипт предназначен для свежего devctl UserTestSpace/<snapshot>/project.
Запускайте его без sudo. Все результаты остаются в disposable-копии UserTestSpace;
acceptance-проект не модифицируется.
USAGE
}

PROJECT=""
LICENSES_FROM=""
BOOTSTRAP_ARTIFACTS=""
OUTPUT=""
WITH_GATES=0
FULL_BUILD=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --project)
      [ "$#" -ge 2 ] || { echo "--project требует путь" >&2; exit 64; }
      PROJECT=$2
      shift 2
      ;;
    --licenses-from)
      [ "$#" -ge 2 ] || { echo "--licenses-from требует путь" >&2; exit 64; }
      LICENSES_FROM=$2
      shift 2
      ;;
    --bootstrap-artifacts)
      [ "$#" -ge 2 ] || { echo "--bootstrap-artifacts требует путь" >&2; exit 64; }
      BOOTSTRAP_ARTIFACTS=$2
      shift 2
      ;;
    --with-gates)
      WITH_GATES=1
      shift
      ;;
    --full-build)
      FULL_BUILD=1
      shift
      ;;
    --output)
      [ "$#" -ge 2 ] || { echo "--output требует путь" >&2; exit 64; }
      OUTPUT=$2
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Неизвестный аргумент: $1" >&2
      usage >&2
      exit 64
      ;;
  esac
done

if [ "${EUID:-$(id -u)}" -eq 0 ]; then
  cat >&2 <<'ROOT'
UserTestSpace acceptance нельзя запускать через sudo/root.
Причина: root меняет HOME/XDG state, из-за чего rn-apk теряет пользовательский
ContentStore, bootstrap-cache, лицензии и signing identity.
Запустите ту же команду от обычного пользователя.
ROOT
  exit 77
fi

[ -n "$PROJECT" ] || { echo "--project обязателен" >&2; exit 64; }

SCRIPT_SOURCE=${BASH_SOURCE[0]}
ROOT=$(CDPATH= cd -- "$(dirname -- "$SCRIPT_SOURCE")/.." && pwd)
[ -f "$ROOT/Cargo.toml" ] || {
  echo "Не удалось определить корень rn-apk: $ROOT (Cargo.toml отсутствует)" >&2
  exit 66
}

PROJECT=$(realpath "$PROJECT")
[ -f "$PROJECT/package.json" ] || { echo "В проекте нет package.json: $PROJECT" >&2; exit 66; }
[ -d "$PROJECT/android" ] || { echo "В проекте нет materialized android/: $PROJECT" >&2; exit 66; }

if [ -n "$LICENSES_FROM" ]; then
  LICENSES_FROM=$(realpath "$LICENSES_FROM")
fi
if [ -n "$BOOTSTRAP_ARTIFACTS" ]; then
  BOOTSTRAP_ARTIFACTS=$(realpath "$BOOTSTRAP_ARTIFACTS")
  [ -d "$BOOTSTRAP_ARTIFACTS" ] || {
    echo "Каталог bootstrap-артефактов не найден: $BOOTSTRAP_ARTIFACTS" >&2
    exit 66
  }
fi

if [ -z "$OUTPUT" ]; then
  OUTPUT="$ROOT/acceptance-results/$(date +%Y%m%d_%H%M%S)"
else
  mkdir -p "$OUTPUT"
  OUTPUT=$(realpath "$OUTPUT")
fi
mkdir -p "$OUTPUT"

LOG="$OUTPUT/acceptance.log"
SUMMARY="$OUTPUT/summary.txt"
: > "$LOG"
: > "$SUMMARY"

note() {
  printf '%s\n' "$*" | tee -a "$LOG"
}

run() {
  note "+ $*"
  "$@" > >(tee -a "$LOG") 2> >(tee -a "$LOG" >&2)
}

TARGET_DIR=${RN_APK_ACCEPTANCE_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/rn-apk/devctl-cargo-target}
mkdir -p "$TARGET_DIR"
TARGET_DIR=$(realpath "$TARGET_DIR")
export CARGO_TARGET_DIR="$TARGET_DIR"

note "rn-apk: UserTestSpace acceptance"
note "source:      $ROOT"
note "project:     $PROJECT"
note "results:     $OUTPUT"
note "cargoTarget: $CARGO_TARGET_DIR"
note "user:        $(id -un) (uid=$(id -u))"

cd "$ROOT"

if [ "$WITH_GATES" -eq 1 ]; then
  run cargo fmt --all -- --check
  run cargo check --locked --workspace --all-targets
  run cargo clippy --locked --workspace --all-targets -- -D warnings
  run cargo test --locked --workspace --all-targets
fi

run cargo build --locked --release
BIN="$CARGO_TARGET_DIR/release/rn-apk"
[ -x "$BIN" ] || { echo "Release-бинарник не найден: $BIN" >&2; exit 70; }

if [ -n "$LICENSES_FROM" ]; then
  run "$BIN" capsule license import-android --from "$LICENSES_FROM"
fi

BOOTSTRAP_ARGS=(bootstrap --json)
if [ -n "$BOOTSTRAP_ARTIFACTS" ]; then
  BOOTSTRAP_ARGS+=(--artifact-dir "$BOOTSTRAP_ARTIFACTS")
fi
run "$BIN" "${BOOTSTRAP_ARGS[@]}"

set +e
"$BIN" doctor "$PROJECT" --json > "$OUTPUT/doctor.json" 2> >(tee -a "$LOG" >&2)
DOCTOR_STATUS=$?
set -e
printf '%s\n' "$DOCTOR_STATUS" > "$OUTPUT/doctor.exit"
note "doctor exit: $DOCTOR_STATUS (до trusted probe ненулевой код допустим)"

run "$BIN" plan "$PROJECT" --probe --output "$OUTPUT/build-plan.json"

run "$BIN" build "$PROJECT" \
  --engine compat \
  --variant release \
  --abi arm64-v8a \
  --network build \
  --sandbox standard \
  --signing dev \
  --stop-after probe \
  --output "$OUTPUT/probe-dist"

if [ "$FULL_BUILD" -eq 1 ]; then
  run "$BIN" build "$PROJECT" \
    --engine compat \
    --variant release \
    --abi arm64-v8a \
    --network build \
    --sandbox standard \
    --signing dev \
    --output "$OUTPUT/apk-dist"
fi

{
  echo "status=ok"
  echo "source=$ROOT"
  echo "project=$PROJECT"
  echo "doctorExit=$DOCTOR_STATUS"
  echo "plan=$OUTPUT/build-plan.json"
  echo "probe=$OUTPUT/probe-dist"
  if [ -n "$BOOTSTRAP_ARTIFACTS" ]; then
    echo "bootstrapArtifacts=$BOOTSTRAP_ARTIFACTS"
  fi
  if [ "$FULL_BUILD" -eq 1 ]; then
    echo "apk=$OUTPUT/apk-dist"
  fi
} | tee "$SUMMARY"

note "acceptance complete"
