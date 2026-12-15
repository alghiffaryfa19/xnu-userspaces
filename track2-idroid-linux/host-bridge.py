#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Linux Host Hardware Bridge for iDroid (Battery + Bidirectional Wi-Fi).

Connects to ikernel's --battery-socket and --wifi-socket Unix domain sockets:
1. Battery ('IDBT'): Streams real Linux /sys/class/power_supply/* readings
   (capacity %, charging/discharging/full, AC/USB/wireless plugged, mV, mA, temp, cycles)
   so macOS / iOS / iPadOS show live battery percentage & charging status.
2. Wi-Fi ('IDWF' + 'IDWS' <-> 'IDWC'): Streams real Linux NetworkManager (nmcli)
   Wi-Fi status and nearby AP scan list, and executes guest Wi-Fi control commands
   (power on/off, scan, connect SSID/password, disconnect) on the Linux host.
"""
import glob
import ipaddress
import os
import re
import select
import socket
import struct
import subprocess
import sys
import threading
import time

MAGIC_IDBT = 0x54424449  # 'IDBT'
MAGIC_IDWF = 0x46574449  # 'IDWF'
MAGIC_IDWS = 0x53574449  # 'IDWS'
MAGIC_IDWC = 0x43574449  # 'IDWC'

# BatteryManager.BATTERY_STATUS_*
BATT_STATUS_UNKNOWN = 1
BATT_STATUS_CHARGING = 2
BATT_STATUS_DISCHARGING = 3
BATT_STATUS_NOT_CHARGING = 4
BATT_STATUS_FULL = 5

# BatteryManager.BATTERY_PLUGGED_*
PLUGGED_AC = 1
PLUGGED_USB = 2
PLUGGED_WIRELESS = 4

# wifi::Security
SEC_UNKNOWN = 0
SEC_OPEN = 1
SEC_WEP = 2
SEC_WPA2 = 3
SEC_WPA3 = 4
SEC_EAP = 5

# wifi::CmdKind
CMD_POWER = 1
CMD_SCAN = 2
CMD_ASSOCIATE = 3
CMD_DISASSOCIATE = 4


def read_sysfs(path: str, default: str = "") -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as f:
            return f.read().strip()
    except OSError:
        return default


def read_sysfs_int(path: str, default: int = 0) -> int:
    s = read_sysfs(path)
    try:
        return int(s)
    except ValueError:
        return default


def read_linux_battery():
    """Returns tuple (percent, status, plugged, present, temp_01c, mv, ma, charge_mah, cycles) or None."""
    bat_dir = None
    plugged = 0
    for d in sorted(glob.glob("/sys/class/power_supply/*")):
        ptype = read_sysfs(os.path.join(d, "type"))
        if ptype == "Battery" and bat_dir is None:
            bat_dir = d
        elif ptype in ("Mains", "USB", "Wireless"):
            online = read_sysfs_int(os.path.join(d, "online"), 0)
            if online:
                if ptype == "Mains":
                    plugged |= PLUGGED_AC
                elif ptype == "USB":
                    plugged |= PLUGGED_USB
                elif ptype == "Wireless":
                    plugged |= PLUGGED_WIRELESS

    if not bat_dir:
        return None

    present = read_sysfs_int(os.path.join(bat_dir, "present"), 1)
    percent = max(0, min(100, read_sysfs_int(os.path.join(bat_dir, "capacity"), 100)))
    st_str = read_sysfs(os.path.join(bat_dir, "status"), "Discharging")
    if st_str == "Charging":
        status = BATT_STATUS_CHARGING
        if plugged == 0:
            plugged = PLUGGED_USB
    elif st_str == "Full":
        status = BATT_STATUS_FULL
        if plugged == 0:
            plugged = PLUGGED_USB
    elif st_str == "Not charging":
        status = BATT_STATUS_NOT_CHARGING
    elif st_str == "Discharging":
        status = BATT_STATUS_DISCHARGING
    else:
        status = BATT_STATUS_UNKNOWN

    # Voltage (µV -> mV)
    uv = read_sysfs_int(os.path.join(bat_dir, "voltage_now"), 3850000)
    mv = uv // 1000 if abs(uv) > 20000 else uv
    if mv <= 0:
        mv = 3850

    # Current (µA -> mA; negative while discharging)
    ua = read_sysfs_int(os.path.join(bat_dir, "current_now"), 0)
    ma = int(ua / 1000) if abs(ua) > 50000 else ua
    if status == BATT_STATUS_DISCHARGING and ma > 0:
        ma = -ma
    elif status == BATT_STATUS_CHARGING and ma < 0:
        ma = -ma

    # Temperature (Linux power_supply reports 0.1 C already)
    temp_01c = read_sysfs_int(os.path.join(bat_dir, "temp"), 300)

    # Charge remaining (mAh)
    charge_full_u = read_sysfs_int(os.path.join(bat_dir, "charge_full"), 0)
    if charge_full_u <= 0:
        charge_full_u = read_sysfs_int(os.path.join(bat_dir, "charge_full_design"), 0)
    full_mah = charge_full_u // 1000 if charge_full_u > 100000 else charge_full_u
    charge_mah = (full_mah * percent // 100) if full_mah > 0 else -1

    cycles = read_sysfs_int(os.path.join(bat_dir, "cycle_count"), -1)
    return (percent, status, plugged, present, temp_01c, mv, ma, charge_mah, cycles)


def battery_loop(sock_path: str):
    announced = False
    while True:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(sock_path)
        except OSError:
            time.sleep(0.15)
            continue
        try:
            last = None
            while True:
                reading = read_linux_battery()
                if reading is not None:
                    if not announced:
                        print(
                            f"host-bridge: battery connected ({reading[0]}%, status={reading[1]}, "
                            f"plugged={reading[2]}, {reading[5]}mV, {reading[6]}mA, cycles={reading[8]})",
                            flush=True,
                        )
                        announced = True
                    if reading != last:
                        pkt = struct.pack("<I9i", MAGIC_IDBT, *reading)
                        s.sendall(pkt)
                        last = reading
                time.sleep(2.0)
        except OSError:
            pass
        finally:
            try:
                s.close()
            except OSError:
                pass
        time.sleep(0.5)


def run_cmd(args, timeout=5.0) -> str:
    try:
        r = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
        return r.stdout if r.returncode == 0 else ""
    except (OSError, subprocess.SubprocessError):
        return ""


def parse_security(sec: str) -> int:
    s = sec.upper()
    if "802.1X" in s or "EAP" in s:
        return SEC_EAP
    if "WPA3" in s or "SAE" in s:
        return SEC_WPA3
    if "WPA" in s:
        return SEC_WPA2
    if "WEP" in s:
        return SEC_WEP
    if not s or s == "--":
        return SEC_OPEN
    return SEC_UNKNOWN


def parse_bssid(bssid_str: str) -> bytes:
    cleaned = bssid_str.replace("\\:", ":").strip()
    parts = cleaned.split(":")
    if len(parts) == 6:
        try:
            return bytes(int(p, 16) for p in parts)
        except ValueError:
            pass
    return b"\x00" * 6


def parse_freq(freq_str: str) -> int:
    m = re.search(r"(\d+)", freq_str)
    return int(m.group(1)) if m else 5180


def signal_to_rssi(sig_str: str) -> int:
    try:
        sig = max(0, min(100, int(sig_str)))
        return -100 + (sig * 65 // 100)  # 0..100 -> -100..-35 dBm
    except ValueError:
        return -60


def split_nmcli_escaped(line: str):
    """Split nmcli -t line on unescaped ':'."""
    out = []
    cur = []
    esc = False
    for ch in line:
        if esc:
            cur.append(ch)
            esc = False
        elif ch == "\\":
            esc = True
        elif ch == ":":
            out.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    out.append("".join(cur))
    return out


def detect_wifi_iface() -> str:
    out = run_cmd(["nmcli", "-t", "-f", "DEVICE,TYPE", "dev"])
    for line in out.splitlines():
        parts = split_nmcli_escaped(line)
        if len(parts) >= 2 and parts[1] == "wifi":
            return parts[0]
    return "wlan0"


def get_iface_ipv4(iface: str):
    addr_i, mask_i, gw_i = 0, 0, 0
    out = run_cmd(["ip", "-4", "-o", "addr", "show", "dev", iface])
    m = re.search(r"inet\s+(\d+\.\d+\.\d+\.\d+)/(\d+)", out)
    if m:
        net = ipaddress.IPv4Interface(f"{m.group(1)}/{m.group(2)}")
        addr_i = struct.unpack("!I", net.ip.packed)[0]
        mask_i = struct.unpack("!I", net.netmask.packed)[0]
        # Network byte order stored in uint32 little-endian field -> use native u32 of packed bytes
        addr_i = struct.unpack("<I", net.ip.packed)[0]
        mask_i = struct.unpack("<I", net.netmask.packed)[0]
    rout = run_cmd(["ip", "-4", "route", "show", "default", "dev", iface])
    mg = re.search(r"via\s+(\d+\.\d+\.\d+\.\d+)", rout)
    if mg:
        gw_i = struct.unpack("<I", ipaddress.IPv4Address(mg.group(1)).packed)[0]
    return addr_i, mask_i, gw_i


def read_linux_wifi(iface: str):
    radio = run_cmd(["nmcli", "radio", "wifi"]).strip().lower()
    powered = 1 if radio == "enabled" else 0
    associated = 0
    rssi = -55
    freq = 5180
    link_speed = 0
    ssid_b = b""
    bssid_b = b"\x00" * 6
    sec = SEC_UNKNOWN
    scan_entries = []

    if powered:
        out = run_cmd(["nmcli", "-t", "-f", "IN-USE,SSID,BSSID,FREQ,SIGNAL,SECURITY,RATE", "dev", "wifi", "list", "--rescan", "no"])
        seen_ssids = {}
        for line in out.splitlines():
            parts = split_nmcli_escaped(line)
            if len(parts) < 7:
                continue
            in_use, ssid_s, bssid_s, freq_s, sig_s, sec_s, rate_s = parts[:7]
            if not ssid_s:
                continue
            e_rssi = signal_to_rssi(sig_s)
            e_freq = parse_freq(freq_s)
            e_bssid = parse_bssid(bssid_s)
            e_sec = parse_security(sec_s)
            e_ssid_b = ssid_s.encode("utf-8")[:32]
            if in_use.strip() == "*":
                associated = 1
                rssi = e_rssi
                freq = e_freq
                ssid_b = e_ssid_b
                bssid_b = e_bssid
                sec = e_sec
                mr = re.search(r"(\d+)", rate_s)
                link_speed = int(mr.group(1)) if mr else 400
            prev = seen_ssids.get(e_ssid_b)
            if prev is None or e_rssi > prev[0]:
                seen_ssids[e_ssid_b] = (e_rssi, e_freq, e_ssid_b, e_bssid, e_sec)
        scan_entries = sorted(seen_ssids.values(), key=lambda x: x[0], reverse=True)[:32]

    ipv4_addr, ipv4_mask, ipv4_gw = get_iface_ipv4(iface) if associated else (0, 0, 0)

    ssid_pad = ssid_b.ljust(32, b"\x00")
    report_pkt = struct.pack(
        "<IIIiIIIIII32s6sB9s",
        MAGIC_IDWF,
        powered,
        associated,
        rssi,
        freq,
        link_speed,
        ipv4_addr,
        ipv4_mask,
        ipv4_gw,
        len(ssid_b),
        ssid_pad,
        bssid_b,
        sec,
        b"\x00" * 9,
    )

    scan_body = bytearray()
    for e_rssi, e_freq, e_ssid_b, e_bssid, e_sec in scan_entries:
        scan_body += struct.pack(
            "<iII32s6sBB",
            e_rssi,
            e_freq,
            len(e_ssid_b),
            e_ssid_b.ljust(32, b"\x00"),
            e_bssid,
            e_sec,
            0,
        )
    scan_pkt = struct.pack("<II", MAGIC_IDWS, len(scan_entries)) + bytes(scan_body)
    return report_pkt, scan_pkt, (powered, associated, ssid_b.decode("utf-8", errors="ignore"), len(scan_entries))


def handle_wifi_cmd(iface: str, kind: int, arg: int, ssid: str, psk: str):
    if kind == CMD_POWER:
        state = "on" if arg else "off"
        print(f"host-bridge: wifi cmd POWER -> {state}", flush=True)
        subprocess.run(["nmcli", "radio", "wifi", state], capture_output=True, timeout=8)
    elif kind == CMD_SCAN:
        subprocess.run(["nmcli", "dev", "wifi", "rescan", "ifname", iface], capture_output=True, timeout=8)
    elif kind == CMD_ASSOCIATE and ssid:
        print(f"host-bridge: wifi cmd ASSOCIATE -> ssid='{ssid}' (has_psk={bool(psk)})", flush=True)
        if psk:
            cmd = ["nmcli", "dev", "wifi", "connect", ssid, "password", psk, "ifname", iface]
        else:
            # Try saved connection profile first, else open network connect
            r = subprocess.run(["nmcli", "con", "up", "id", ssid], capture_output=True, timeout=15)
            if r.returncode == 0:
                return
            cmd = ["nmcli", "dev", "wifi", "connect", ssid, "ifname", iface]
        subprocess.run(cmd, capture_output=True, timeout=15)
    elif kind == CMD_DISASSOCIATE:
        print(f"host-bridge: wifi cmd DISASSOCIATE -> {iface}", flush=True)
        subprocess.run(["nmcli", "dev", "disconnect", iface], capture_output=True, timeout=8)


def wifi_loop(sock_path: str):
    iface = detect_wifi_iface()
    announced = False
    while True:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(sock_path)
        except OSError:
            time.sleep(0.15)
            continue
        try:
            last_report = None
            last_scan = None
            next_poll = 0.0
            rx_buf = bytearray()
            while True:
                now = time.monotonic()
                if now >= next_poll:
                    report_pkt, scan_pkt, summary = read_linux_wifi(iface)
                    if not announced:
                        print(
                            f"host-bridge: wifi connected (iface={iface}, powered={summary[0]}, "
                            f"assoc={summary[1]}, ssid='{summary[2]}', scan_aps={summary[3]})",
                            flush=True,
                        )
                        announced = True
                    if scan_pkt != last_scan:
                        s.sendall(scan_pkt)
                        last_scan = scan_pkt
                    if report_pkt != last_report:
                        s.sendall(report_pkt)
                        last_report = report_pkt
                    next_poll = now + 3.0

                rlist, _, _ = select.select([s], [], [], 0.2)
                if rlist:
                    chunk = s.recv(4096)
                    if not chunk:
                        break
                    rx_buf += chunk
                    while len(rx_buf) >= 116:
                        magic, kind, arg, ssid_len, psk_len, ssid_raw, psk_raw = struct.unpack(
                            "<IIIII32s64s", rx_buf[:116]
                        )
                        del rx_buf[:116]
                        if magic != MAGIC_IDWC:
                            rx_buf.clear()
                            break
                        ssid = ssid_raw[: min(ssid_len, 32)].decode("utf-8", errors="ignore")
                        psk = psk_raw[: min(psk_len, 64)].decode("utf-8", errors="ignore")
                        try:
                            handle_wifi_cmd(iface, kind, arg, ssid, psk)
                        except (OSError, subprocess.SubprocessError) as e:
                            print(f"host-bridge: wifi cmd error: {e}", flush=True)
                        # Force immediate status refresh after command
                        next_poll = 0.0
        except OSError:
            pass
        finally:
            try:
                s.close()
            except OSError:
                pass
        time.sleep(0.5)


def sanitize_field(s: str) -> str:
    return (
        s.replace("\\", " ")
        .replace('"', "'")
        .replace("\t", " ")
        .replace("\r", " ")
        .replace("\n", " ")
        .strip()[:240]
    )


def notify_loop(guest_root: str):
    """Forwards Linux org.freedesktop.Notifications D-Bus calls into macOS Notification Center."""
    if not guest_root or not os.path.isdir(guest_root):
        return
    if not subprocess.run(["which", "dbus-monitor"], capture_output=True).returncode == 0:
        return
    queue_path = os.path.join(guest_root, "private/tmp/idroid-notify.queue")
    os.makedirs(os.path.dirname(queue_path), exist_ok=True)
    print(f"host-bridge: Linux->macOS notification bridge active -> {queue_path}", flush=True)

    while True:
        proc = None
        try:
            proc = subprocess.Popen(
                [
                    "dbus-monitor",
                    "--session",
                    "type='method_call',interface='org.freedesktop.Notifications',member='Notify'",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                bufsize=1,
            )
            in_notify = False
            strings = []
            # Notify signature: (s app_name, u replaces_id, s app_icon, s summary, s body, as actions, a{sv} hints, i expire)
            # So the first 4 top-level string args are: [0]=app_name, [1]=app_icon, [2]=summary, [3]=body
            for raw_line in proc.stdout:
                line = raw_line.strip()
                if line.startswith("method call ") and "member=Notify" in line:
                    in_notify = True
                    strings = []
                    continue
                if not in_notify:
                    continue
                if line.startswith("string \""):
                    val = line[8:-1] if line.endswith('"') else line[8:]
                    strings.append(val)
                    if len(strings) == 4:
                        app = sanitize_field(strings[0] or "Linux")
                        title = sanitize_field(strings[2] or app)
                        body = sanitize_field(strings[3])
                        if title or body:
                            try:
                                if os.path.exists(queue_path) and os.path.getsize(queue_path) > 262144:
                                    open(queue_path, "w", encoding="utf-8").close()
                                with open(queue_path, "a", encoding="utf-8") as qf:
                                    qf.write(f"{app}\t{title}\t{body}\n")
                                    qf.flush()
                            except OSError:
                                pass
                        in_notify = False
                elif line.startswith("array [") or line.startswith("method "):
                    in_notify = False
        except (OSError, subprocess.SubprocessError):
            pass
        finally:
            if proc:
                try:
                    proc.terminate()
                except OSError:
                    pass
        time.sleep(2.0)


def main() -> int:
    if len(sys.argv) < 3:
        print(f"Usage: {sys.argv[0]} <battery.sock> <wifi.sock> [macos_root]", file=sys.stderr)
        return 2
    batt_sock, wifi_sock = sys.argv[1], sys.argv[2]
    guest_root = sys.argv[3] if len(sys.argv) >= 4 else ""
    tb = threading.Thread(target=battery_loop, args=(batt_sock,), daemon=True)
    tw = threading.Thread(target=wifi_loop, args=(wifi_sock,), daemon=True)
    tb.start()
    tw.start()
    if guest_root:
        tn = threading.Thread(target=notify_loop, args=(guest_root,), daemon=True)
        tn.start()
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
