#!/usr/bin/env python3
"""PTY 虚拟串口设备：在伪终端主端仿真四种固件的握手与应答时序。

用法: python3 pty_device.py <grbl|marlin|kat|ebb> <ready_file> <log_file>
创建 PTY 后把从端设备名写入 ready_file，随后在主端按固件协议应答，
直到对端关闭或 40 秒超时。所有收发带时间戳写入 log_file。
"""
import os, pty, sys, time, select

fw = sys.argv[1]
ready = sys.argv[2]
logfile = sys.argv[3]

master, slave = pty.openpty()
slave_name = os.ttyname(slave)
with open(ready, "w") as f:
    f.write(slave_name)

log = open(logfile, "w")
def logline(s):
    log.write(f"{time.time():.3f} {s}\n")
    log.flush()

def respond(lines):
    for l in lines:
        os.write(master, (l + "\r\n").encode())
        logline("DEV-> " + l)

def handle(line):
    if fw == "grbl":
        if line == "$$":
            return ["$0=10", "$30=12000", "$31=18000", "$6=1", "ok"]
        if line == "?":
            return ["<Idle|MPos:0.000,0.000,0.000|FS:0,0>"]
        return ["ok"]
    if fw == "marlin":
        if line == "M115":
            return ["FIRMWARE_NAME:Marlin 2.0.9 (Dec 2021) SOURCE_CODE_URL:github.com/MarlinFirmware", "ok"]
        return ["ok"]
    if fw == "kat":
        if line == "M115":
            return ["FIRMWARE_NAME:Marlin 2.0.9 K_AT paper-writer", "ok"]
        if line == "M998":
            return ["paper ready", "ok"]
        return ["ok"]
    if fw == "ebb":
        if line in ("V", "VV"):
            return ["EBB Version 3.0.2", "OK"]
        if line.startswith("QM"):
            return ["QM,1"]
        return ["OK"]
    return ["ok"]

logline(f"=== PTY device {fw} on {slave_name} ===")
buf = b""
start = time.time()
while time.time() - start < 40:
    r, _, _ = select.select([master], [], [], 0.5)
    if not r:
        continue
    try:
        data = os.read(master, 4096)
    except OSError:
        break
    if not data:
        break
    buf += data
    if b"\x18" in buf:
        buf = buf.replace(b"\x18", b"")
        logline("HOST-> [0x18 soft-reset]")
        if fw == "grbl":
            respond(["", "Grbl 1.1f ['$' for help]"])
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        line = line.rstrip(b"\r").decode(errors="replace").strip()
        if not line:
            continue
        logline("HOST-> " + line)
        respond(handle(line))
logline("=== device exit ===")
log.close()