#!/bin/sh
set -eu

if [ "$#" -lt 6 ]; then
  echo "usage: $0 RN_APK PROJECT KIT SIGNED_CATALOG TRUST_ROOT OUTPUT [BUILD_ARGS...]" >&2
  exit 64
fi

launcher=$1
project=$2
kit=$3
catalog=$4
trust=$5
output=$6
shift 6

for command in java javac gradle sdkmanager aapt2 adb node docker podman; do
  if command -v "$command" >/dev/null 2>&1; then
    echo "clean Arch precondition failed: $command is present" >&2
    exit 65
  fi
done

for variable in ANDROID_HOME ANDROID_SDK_ROOT JAVA_HOME GRADLE_HOME NODE_PATH; do
  eval "value=\${$variable-}"
  if [ -n "$value" ]; then
    echo "clean Arch precondition failed: $variable is set" >&2
    exit 65
  fi
done

state=$(mktemp -d)
trap 'rm -rf "$state"' EXIT HUP INT TERM
export XDG_CACHE_HOME="$state/cache"
export XDG_CONFIG_HOME="$state/config"
export XDG_DATA_HOME="$state/data"

"$launcher" kit import "$kit" --trust-root "$trust"
"$launcher" build "$project" \
  --catalog "$catalog" \
  --trust-root "$trust" \
  --offline \
  --sandbox strict \
  --reproducible strict \
  --output "$output" \
  "$@"

test -n "$(find "$output" -type f -name '*-signed.apk' -print -quit)"
test -n "$(find "$output" -type f -name provenance.json -print -quit)"

for command in java javac gradle sdkmanager aapt2 adb node docker podman; do
  if command -v "$command" >/dev/null 2>&1; then
    echo "zero-local-dependency postcondition failed: $command appeared" >&2
    exit 66
  fi
done
