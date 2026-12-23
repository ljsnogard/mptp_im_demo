#!/usr/bin/env bash
# 一次过启动 Android 模拟器、im_server 与 client_app。
#
# 手动执行方法见 README.md 的「Android 模拟器」章节。
# 环境变量：
#   IM_ANDROID_AVD=im_demo_b     AVD 名称
#   IM_ANDROID_SERIAL=emulator-5554
#   IM_ANDROID_HEADLESS=1        给 emulator 加 -no-window
#   IM_ANDROID_PORT=7777         服务端端口
#   IM_NSH_PORT=8790             Android 开发会话端口（与 Linux 桌面同时运行时要换一个）
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
log_dir="${IM_LOG_DIR:-$repo_dir/.tmp}"
mkdir -p "$log_dir"

avd="${IM_ANDROID_AVD:-im_demo_b}"
serial="${IM_ANDROID_SERIAL:-emulator-5554}"
http_port="${IM_ANDROID_PORT:-7777}"
nsh_port="${IM_NSH_PORT:-8790}"

if [[ -n "${ANDROID_HOME:-}" ]]; then
  export PATH="$ANDROID_HOME/platform-tools:$ANDROID_HOME/emulator:$PATH"
fi

if ! command -v nsh >/dev/null 2>&1; then
  echo "nsh 不在 PATH 中" >&2
  exit 1
fi

# 1) 首次使用 Android 目标时准备 runtime。
component_list="$(nsh component list 2>&1 || true)"
if ! grep -Eq '^android[[:space:]]+installed' <<<"$component_list"; then
  echo "安装 nsh Android runtime…"
  nsh component add android
fi

# 2) 如设备未上线，启动 AVD 并等待启动完成。
#    如果已有模拟器是之前以 -no-window 启动的，可见模式下先停掉它再重启，
#    避免“just android 启动了但看不到窗口”。
if [[ "${IM_ANDROID_HEADLESS:-0}" != "1" ]]; then
  emulator_pid_="$(pgrep -f "qemu-system.*-avd[[:space:]]+${avd}([[:space:]]|$)" | head -1 || true)"
  if [[ -n "${emulator_pid_}" ]] && tr '\0' ' ' < "/proc/${emulator_pid_}/cmdline" 2>/dev/null | grep -q -- '-no-window'; then
    echo "模拟器当前以无窗口模式运行，切换为可见窗口…"
    adb -s "$serial" emu kill >/dev/null 2>&1 || true
    for _ in $(seq 1 30); do
      if ! kill -0 "$emulator_pid_" 2>/dev/null; then
        break
      fi
      sleep 1
    done
    if kill -0 "$emulator_pid_" 2>/dev/null; then
      kill "$emulator_pid_" 2>/dev/null || true
    fi
    sleep 1
  fi
fi

if ! adb devices 2>/dev/null | grep -Eq "^${serial}[[:space:]]+device"; then
  avd_home="${ANDROID_AVD_HOME:-$HOME/.config/.android/avd}"
  avd_dir="$avd_home/${avd}.avd"
  if [[ -d "$avd_dir" ]] && ! pgrep -f "qemu-system.*-avd[[:space:]]+${avd}([[:space:]]|$)" >/dev/null 2>&1; then
    # 上次强制退出残留的锁会让 emulator 等待 snapshot 锁超时。
    rm -f "$avd_dir"/*.lock "$avd_dir"/snapshots/*.lock 2>/dev/null || true
  fi

  emulator_args=(
    -avd "$avd"
    -no-audio
    -no-boot-anim
    -gpu swiftshader_indirect
    -no-snapshot
    -no-snapshot-save
  )
  if [[ ! -e /dev/kvm ]]; then
    emulator_args+=(-no-accel)
  fi
  if [[ "${IM_ANDROID_HEADLESS:-0}" == "1" ]]; then
    emulator_args+=(-no-window)
  fi

  echo "启动 Android 模拟器 $avd（日志：$log_dir/android-emulator.log）…"
  setsid emulator "${emulator_args[@]}" > "$log_dir/android-emulator.log" 2>&1 &

  timeout 600 adb wait-for-device
  for _ in $(seq 1 120); do
    if [[ "$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" == "1" ]]; then
      break
    fi
    sleep 5
  done
  if [[ "$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" != "1" ]]; then
    echo "Android 模拟器未在限定时间内启动完成；查看 $log_dir/android-emulator.log" >&2
    exit 1
  fi
  echo "Android 模拟器已启动：$serial"
fi

# 3) 如服务端端口未监听，启动 im_server。
if ! (exec 3<>"/dev/tcp/127.0.0.1/$http_port") 2>/dev/null; then
  echo "启动 im_server（日志：$log_dir/im_server.log）…"
  (cd "$repo_dir" && setsid cargo run -p im_server > "$log_dir/im_server.log" 2>&1 &)
  for _ in $(seq 1 180); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$http_port") 2>/dev/null; then
      break
    fi
    sleep 1
  done
  if ! (exec 3<>"/dev/tcp/127.0.0.1/$http_port") 2>/dev/null; then
    echo "im_server 未在限定时间内监听 127.0.0.1:$http_port；查看 $log_dir/im_server.log" >&2
    exit 1
  fi
fi

# 4) 运行 nsh 开发会话；这是持续运行的前台命令，Ctrl+C 结束。
cd "$repo_dir/crates/client_app"
exec nsh run --target android --device "$serial" --port "$nsh_port"
