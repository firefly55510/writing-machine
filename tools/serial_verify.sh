#!/usr/bin/env bash
# 四固件串口握手时序验证（PTY 回环，无需实机）。
#
# 用 tokio-serial 真实串口代码路径（cargo build -p wm-cli --features serial）
# 连接 Python PTY 虚拟设备，逐固件验证握手顺序与整程序下发的逐行应答。
#
# 用法: tools/serial_verify.sh [字库目录]
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WM="$ROOT/target/debug/wm"
FD="${1:-$ROOT/../gcodeFonts}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [ ! -x "$WM" ]; then
  echo "未找到 $WM，请先: cargo build -p wm-cli --features serial" >&2
  exit 1
fi

fail=0
for fw in grbl marlin kat ebb; do
  "$WM" gcode "中文书写机器" --font 楷体 --firmware "$fw" -o "$TMP/job.gcode" --font-dir "$FD" >/dev/null 2>&1
  python3 "$ROOT/tools/pty_device.py" "$fw" "$TMP/ready" "$TMP/log" &
  hpid=$!
  for _ in $(seq 1 50); do [ -f "$TMP/ready" ] && break; sleep 0.1; done
  port="$(cat "$TMP/ready" 2>/dev/null)"
  timeout 40 "$WM" send "$TMP/job.gcode" --port "$port" --firmware "$fw" --font-dir "$FD" > "$TMP/out" 2>&1
  ec=$?
  sleep 0.3; kill "$hpid" 2>/dev/null
  sent=$(grep -c '^>>>' "$TMP/out")
  ack=$(grep -c '^<<< ok\|^<<< OK' "$TMP/out")
  ver=$(grep -o '版本 Some([^)]*)' "$TMP/out" | head -1)
  if [ "$ec" -eq 0 ] && [ "$sent" -eq "$ack" ] && [ "$sent" -gt 0 ]; then
    echo "[ok]   $fw  $ver  发送 $sent / 应答 $ack"
  else
    echo "[FAIL] $fw  exit=$ec 发送 $sent / 应答 $ack"
    fail=1
  fi
  rm -f "$TMP/ready" "$TMP/log"
done
[ "$fail" -eq 0 ] && echo "== 串口握手验证全部通过 ==" || echo "== 存在失败项 =="
exit "$fail"