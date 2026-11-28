#!/usr/bin/env bash
# 生成/刷新 android/ 的 Gradle wrapper（gradle-wrapper.jar 需要入库）。
#
# 只在首次搭建工程或升级 Gradle 版本时执行；之后 ./gradlew 自带下载逻辑。
# 需要本机已有 gradle（apt install gradle 或下载 zip）：见 GRADLE_BIN。
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="${GRADLE_VERSION:-8.9}"

if [ -n "${GRADLE_BIN:-}" ]; then
  "$GRADLE_BIN" -p "$SRC/android" wrapper --gradle-version "$VERSION" --distribution-type bin
elif command -v gradle >/dev/null; then
  gradle -p "$SRC/android" wrapper --gradle-version "$VERSION" --distribution-type bin
else
  echo "需要 gradle 才能生成 wrapper：" >&2
  echo "  下载：https://services.gradle.org/distributions/gradle-$VERSION-bin.zip" >&2
  echo "  或设置 GRADLE_BIN=/path/to/gradle" >&2
  exit 1
fi

echo "已生成 android/gradle/wrapper/（Gradle $VERSION）"
