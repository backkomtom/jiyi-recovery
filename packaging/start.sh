#!/bin/sh
set -eu
ulimit -c 0

base=$(dirname -- "$0")
machine=$(uname -m)
case "$machine" in
    x86_64|amd64) cpu=x86_64 ;;
    aarch64|arm64) cpu=aarch64 ;;
    loongarch64|loong64)
        # The legacy and current userland ABIs share a kernel machine name.
        flags=$(od -An -tu1 -j48 -N1 /bin/sh | tr -d '[:space:]')
        if [ "$flags" != 67 ]; then
            printf '%s\n' '需要 LoongArch LP64D 的上游 ABI v1 用户空间。' >&2
            exit 1
        fi
        cpu=loongarch64
        ;;
    mips64|mips64el|mips64le|mips64eb)
        # uname -m can report mips64 on both big- and little-endian Linux.
        case "$(printf '\001\000' | od -An -tu2 | tr -d '[:space:]')" in
            1) cpu=mips64el ;;
            256) cpu=mips64 ;;
            *) printf '%s\n' '无法判断 MIPS64 的字节序，请检查 od 命令。' >&2; exit 1 ;;
        esac
        ;;
    *) printf '未支持此处理器架构 %s\n' "$machine" >&2; exit 1 ;;
esac

program=jiyi-recovery
if [ "${1:-}" = '--cli' ]; then
    shift
    program=jiyi-recover
fi
binary="$base/engines/$cpu/$program"
if [ ! -x "$binary" ]; then
    printf '请使用包含 %s 的便携包，并确认解压位置有执行权限。\n' "$cpu" >&2
    exit 1
fi
exec "$binary" --live "$@"
