#!/bin/sh
# 构建成功并核对平台后再原子导出，避免把旧标签或旧归档当成本次产物。
set -eu
cd "$(dirname "$0")/.."

build_platform=${1:-linux/amd64}
case "$build_platform" in
    linux/amd64) build_arch=amd64 ;;
    linux/arm64) build_arch=arm64 ;;
    *) printf '仅支持 linux/amd64 或 linux/arm64\n' >&2; exit 1 ;;
esac
build_version=${2:-$(date -u +%Y%m%d%H%M%S)-$(git rev-parse --short HEAD)}
case "$build_version" in
    ''|[!a-zA-Z0-9]*|*[!a-zA-Z0-9_.-]*) printf '镜像版本只能包含字母、数字、下划线、点和短横线，且以字母或数字开头\n' >&2; exit 1 ;;
esac
build_image="south-admin-rust:${build_version}-${build_arch}"
archive_name="south-admin-rust-${build_version}-${build_arch}.tar"
archive_path="dist/${archive_name}"
if [ -e "$archive_path" ]; then
    printf '归档已存在，请使用新版本号：%s\n' "$archive_path" >&2
    exit 1
fi

docker buildx build --platform "$build_platform" --load --tag "$build_image" .
actual_platform=$(docker image inspect "$build_image" --format '{{.Os}}/{{.Architecture}}')
if [ "$actual_platform" != "$build_platform" ]; then
    printf '镜像平台不符：期望 %s，实际 %s\n' "$build_platform" "$actual_platform" >&2
    exit 1
fi
mkdir -p dist
archive_tmp=$(mktemp "${archive_path}.tmp.XXXXXX")
trap 'rm -f "$archive_tmp"' EXIT
trap 'exit 1' HUP INT TERM
docker save "$build_image" --output "$archive_tmp"
mv "$archive_tmp" "$archive_path"
(cd dist && shasum -a 256 "$archive_name" > "${archive_name}.sha256")
printf '镜像：%s\n平台：%s\n归档：%s\n校验：%s.sha256\n' "$build_image" "$actual_platform" "$archive_path" "$archive_path"
