#!/usr/bin/env bash
# Скачать в отдельный каталог; существующие файлы только проверяются.
set -euo pipefail
out=${1:?usage: bash scripts/fetch-p15.sh /absolute/path/to/archives}
mkdir -p -- "$out"
cd -- "$out"
tmp=$(mktemp -d .fetch-p15.XXXXXXXX)
trap 'rm -f -- "$tmp/archive"; rmdir -- "$tmp"' EXIT
while read -r sha name url; do
    if [[ ! -e "$name" && ! -L "$name" ]]; then
        curl --fail --location --retry 3 --proto '=https' --proto-redir '=https' \
            --output "$tmp/archive" "$url"
        printf '%s  %s\n' "$sha" "$tmp/archive" | sha256sum --check --status
        mv -n -- "$tmp/archive" "$name"
    fi
    printf '%s  %s\n' "$sha" "$name" | sha256sum --check
done <<'SEEDS'
9749e988f437343b7fa832c69ded82a312e41a03116d766797ac14f6f9eee578 node-v22.23.1-linux-x64.tar.xz https://nodejs.org/dist/v22.23.1/node-v22.23.1-linux-x64.tar.xz
d8afc263758141a66e0e3aafc321e783f7016696f4eaea067d340a269037d331 OpenJDK17U-jdk_x64_linux_hotspot_17.0.19_10.tar.gz https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.19%2B10/OpenJDK17U-jdk_x64_linux_hotspot_17.0.19_10.tar.gz
b266d5ff6b90eada6dc3b20cb090e3731302e553a27c5d3e4df1f0d76beaff06 gradle-9.3.1-bin.zip https://downloads.gradle.org/distributions/gradle-9.3.1-bin.zip
37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e platform-36_r02.zip https://dl.google.com/android/repository/platform-36_r02.zip
bd3a4966912eb8b30ed0d00b0cda6b6543b949d5ffe00bea54c04c81e1561d88 build-tools_r35_linux.zip https://dl.google.com/android/repository/build-tools_r35_linux.zip
5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b build-tools_r36_linux.zip https://dl.google.com/android/repository/build-tools_r36_linux.zip
33e16af1a6bbabe12cad54b2117085c07eab7e4fa67cdd831805f0e94fd826c1 android-ndk-r27b-linux.zip https://dl.google.com/android/repository/android-ndk-r27b-linux.zip
9196644852a978012caf7a4067ba1898debf6cc204c3341562771e31080d6869 cmake-3.22.1-linux.zip https://dl.google.com/android/repository/cmake-3.22.1-linux.zip
SEEDS
