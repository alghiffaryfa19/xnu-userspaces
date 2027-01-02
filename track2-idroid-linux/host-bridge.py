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
MAGIC_IDVL = 0x4C564449  # 'IDVL'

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

        # Override with real-time kernel RSSI / link speed / frequency from wpa_cli signal_poll
        if associated:
            sp = run_cmd(["wpa_cli", "-i", iface, "signal_poll"], timeout=2)
            if not sp:
                sp = run_cmd(["sudo", "-n", "wpa_cli", "-i", iface, "signal_poll"], timeout=2)
            for sline in sp.splitlines():
                if sline.startswith("RSSI="):
                    try:
                        v = int(sline.split("=", 1)[1].strip())
                        if -100 <= v <= -10:
                            rssi = v
                    except ValueError:
                        pass
                elif sline.startswith("LINKSPEED="):
                    try:
                        v = int(sline.split("=", 1)[1].strip())
                        if v > 0:
                            link_speed = v
                    except ValueError:
                        pass
                elif sline.startswith("FREQUENCY="):
                    try:
                        v = int(sline.split("=", 1)[1].strip())
                        if v > 2000:
                            freq = v
                    except ValueError:
                        pass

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
        # Matches upstream iDroid wifi::ScanEntry (564 bytes):
        # int32 rssi, uint32 frequency, uint16 capability, uint8 security, uint8 ssid_len,
        # uint8 ssid[32], uint8 bssid[6], uint16 ie_len, uint8 ies[512]
        # Build minimal IEEE 802.11 capability (ESS + short preamble + privacy if secured)
        # and IEs (Tag 0 SSID, Tag 3 DS channel, Tag 48 RSN for WPA2/WPA3) so macOS
        # CoreWLAN / airportd displays all scanned networks instead of "No Networks".
        cap = 0x0401 | (0x0010 if e_sec != SEC_OPEN else 0)
        ies = bytearray()
        ies += bytes([0, len(e_ssid_b)]) + e_ssid_b
        # Channel from frequency (2.4GHz or 5GHz)
        ch = 1
        if 2412 <= e_freq <= 2472:
            ch = (e_freq - 2407) // 5
        elif e_freq == 2484:
            ch = 14
        elif 5180 <= e_freq <= 5885:
            ch = (e_freq - 5000) // 5
        ies += bytes([3, 1, ch & 0xFF])
        if e_sec in (SEC_WPA2, SEC_WPA3):
            # Minimal valid RSN IE (Tag 48, len 20: ver=1, CCMP group, 1x CCMP pairwise, 1x PSK/SAE AKM)
            akm = 8 if e_sec == SEC_WPA3 else 2
            ies += bytes([
                48, 20, 1, 0,
                0x00, 0x0F, 0xAC, 4,
                1, 0, 0x00, 0x0F, 0xAC, 4,
                1, 0, 0x00, 0x0F, 0xAC, akm,
                0, 0,
            ])
        ie_len = min(len(ies), 512)
        scan_body += struct.pack(
            "<iIHBB32s6sH512s",
            e_rssi,
            e_freq,
            cap,
            e_sec,
            len(e_ssid_b),
            e_ssid_b.ljust(32, b"\x00"),
            e_bssid,
            ie_len,
            bytes(ies[:ie_len]).ljust(512, b"\x00"),
        )
    return report_pkt, bytes(scan_body), len(scan_entries), (powered, associated, ssid_b.decode("utf-8", errors="ignore"), len(scan_entries))


def handle_wifi_cmd(iface: str, kind: int, arg: int, ssid: str, psk: str):
    if kind == CMD_POWER:
        state = "on" if arg else "off"
        print(f"host-bridge: wifi cmd POWER -> {state}", flush=True)
        subprocess.run(["nmcli", "radio", "wifi", state], capture_output=True, timeout=8)
    elif kind == CMD_SCAN:
        r = subprocess.run(["nmcli", "dev", "wifi", "rescan", "ifname", iface], capture_output=True, timeout=8)
        if r.returncode != 0:
            subprocess.run(["sudo", "-n", "nmcli", "dev", "wifi", "rescan", "ifname", iface], capture_output=True, timeout=8)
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
        r = subprocess.run(cmd, capture_output=True, timeout=15)
        if r.returncode != 0:
            subprocess.run(["sudo", "-n"] + cmd, capture_output=True, timeout=15)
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
            last_scan_body = None
            scan_seq = 0
            pending_scan_seq = None
            next_poll = 0.0
            next_rescan = time.monotonic() + 5.0
            rx_buf = bytearray()
            while True:
                now = time.monotonic()
                if now >= next_rescan:
                    # Background non-blocking rescan so macOS Wi-Fi menu always sees fresh APs
                    subprocess.Popen(
                        ["nmcli", "dev", "wifi", "rescan", "ifname", iface],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    next_rescan = now + 20.0
                if now >= next_poll:
                    report_pkt, scan_body, scan_count, summary = read_linux_wifi(iface)
                    if not announced:
                        print(
                            f"host-bridge: wifi connected (iface={iface}, powered={summary[0]}, "
                            f"assoc={summary[1]}, ssid='{summary[2]}', scan_aps={summary[3]})",
                            flush=True,
                        )
                        announced = True
                    if pending_scan_seq is not None or scan_body != last_scan_body:
                        seq = pending_scan_seq if pending_scan_seq is not None else (scan_seq + 1)
                        scan_seq = max(scan_seq, seq)
                        pending_scan_seq = None
                        scan_pkt = struct.pack("<III", MAGIC_IDWS, seq, scan_count) + scan_body
                        s.sendall(scan_pkt)
                        last_scan_body = scan_body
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
                    # Upstream iDroid wifi::Command (16 bytes): magic ('IDWC'), seq, op, arg
                    while len(rx_buf) >= 16:
                        magic, seq, op, arg = struct.unpack("<IIII", rx_buf[:16])
                        del rx_buf[:16]
                        if magic != MAGIC_IDWC:
                            rx_buf.clear()
                            break
                        if op == 1:  # kCmdScan
                            try:
                                subprocess.run(
                                    ["nmcli", "dev", "wifi", "rescan", "ifname", iface],
                                    capture_output=True,
                                    timeout=8,
                                )
                            except (OSError, subprocess.SubprocessError) as e:
                                print(f"host-bridge: wifi scan error: {e}", flush=True)
                            pending_scan_seq = seq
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
    queue_path = os.path.join(guest_root, "private/var/db/idroid/notify.queue")
    os.makedirs(os.path.dirname(queue_path), exist_ok=True)
    open(queue_path, "a", encoding="utf-8").close()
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


def set_linux_brightness(pct: int):
    pct = max(0, min(100, int(pct)))
    # Try brightnessctl first (works directly without root on Xiaomi Pad 6S Pro / video group)
    try:
        r = subprocess.run(
            ["brightnessctl", "-c", "backlight", "-q", "set", f"{pct}%"],
            capture_output=True,
            timeout=3,
        )
        if r.returncode == 0:
            print(f"host-bridge: brightness -> {pct}% (brightnessctl)", flush=True)
            return
    except OSError:
        pass
    # Try GNOME Settings Daemon D-Bus (works without root on Wayland/GNOME)
    r = subprocess.run(
        [
            "gdbus", "call", "--session",
            "--dest", "org.gnome.SettingsDaemon.Power",
            "--object-path", "/org/gnome/SettingsDaemon/Power",
            "--method", "org.freedesktop.DBus.Properties.Set",
            "org.gnome.SettingsDaemon.Power.Screen", "Brightness",
            f"<int32 {max(1, pct)}>",
        ],
        capture_output=True,
        timeout=5,
    )
    if r.returncode == 0:
        print(f"host-bridge: brightness -> {pct}% (GNOME D-Bus)", flush=True)
        return
    # Fallback: systemd-logind SetBrightness (works without root on CLI/headless/cage!)
    for d in sorted(glob.glob("/sys/class/backlight/*")):
        name = os.path.basename(d)
        max_b = read_sysfs_int(os.path.join(d, "max_brightness"), 0)
        if max_b > 0:
            val = max(1, (max_b * pct) // 100)
            subprocess.run(
                [
                    "gdbus", "call", "--system",
                    "--dest", "org.freedesktop.login1",
                    "--object-path", "/org/freedesktop/login1/session/auto",
                    "--method", "org.freedesktop.login1.Session.SetBrightness",
                    "backlight", name, str(val),
                ],
                capture_output=True,
                timeout=5,
            )
            print(f"host-bridge: brightness -> {pct}% ({name}={val}/{max_b})", flush=True)
            return


def get_linux_volume():
    """Returns (vol_float_0_to_1, muted_bool) via wpctl."""
    out = run_cmd(["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"])
    m = re.search(r"Volume:\s*([0-9.]+)", out)
    if not m:
        return None
    vol = max(0.0, min(1.0, float(m.group(1))))
    muted = "[MUTED]" in out
    return (0.0 if muted else vol)


def set_linux_volume(vol: float):
    vol = max(0.0, min(1.0, float(vol)))
    if vol <= 0.001:
        subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "1"], capture_output=True, timeout=4)
    else:
        subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "0"], capture_output=True, timeout=4)
        subprocess.run(["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", f"{vol:.3f}"], capture_output=True, timeout=4)


_vol_sync_event = threading.Event()


def volume_loop(vol_sock: str):
    """Bidirectional macOS <-> Linux PipeWire audio volume bridge over volume.sock ('IDVL' + f32)."""
    announced = False
    while True:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(vol_sock)
        except OSError:
            time.sleep(0.5)
            continue
        try:
            if not announced:
                print(f"host-bridge: volume bridge connected ({vol_sock})", flush=True)
                announced = True
            last_host_vol = get_linux_volume()
            if last_host_vol is not None:
                s.sendall(struct.pack("<If", MAGIC_IDVL, last_host_vol))
            next_poll = time.monotonic() + 1.5
            rx = bytearray()
            while True:
                rlist, _, _ = select.select([s], [], [], 0.15)
                if rlist:
                    chunk = s.recv(256)
                    if not chunk:
                        break
                    rx += chunk
                    while len(rx) >= 8:
                        magic, vol = struct.unpack("<If", rx[:8])
                        del rx[:8]
                        if magic == MAGIC_IDVL:
                            set_linux_volume(vol)
                            last_host_vol = max(0.0, min(1.0, vol))
                now = time.monotonic()
                if _vol_sync_event.is_set() or now >= next_poll:
                    _vol_sync_event.clear()
                    hv = get_linux_volume()
                    if hv is not None and (last_host_vol is None or abs(hv - last_host_vol) >= 0.015):
                        s.sendall(struct.pack("<If", MAGIC_IDVL, hv))
                        last_host_vol = hv
                    next_poll = now + 1.5
        except OSError:
            pass
        finally:
            try:
                s.close()
            except OSError:
                pass
        time.sleep(1.0)


def brightness_and_hostctl_loop(guest_root: str):
    """Watches IOKit brightness.set and macOS hostctl command queue."""
    if not guest_root or not os.path.isdir(guest_root):
        return
    shm_bright = os.path.abspath(os.path.join(guest_root, "..", ".ikernel-shm", "brightness.set"))
    ctl_queue = os.path.join(guest_root, "private/var/db/idroid/hostctl.queue")
    os.makedirs(os.path.dirname(ctl_queue), exist_ok=True)
    open(ctl_queue, "a", encoding="utf-8").close()
    last_bmtime = 0.0
    ctl_pos = os.path.getsize(ctl_queue)
    iface = detect_wifi_iface()
    print(f"host-bridge: brightness + hostctl bridge active -> {ctl_queue}", flush=True)

    while True:
        # 1. Check IOKit brightness.set written by ikernel
        try:
            st = os.stat(shm_bright)
            if st.st_mtime > last_bmtime:
                last_bmtime = st.st_mtime
                val = read_sysfs_int(shm_bright, -1)
                if 0 <= val <= 100:
                    set_linux_brightness(val)
        except OSError:
            pass

        # 2. Check macOS hostctl command queue
        try:
            sz = os.path.getsize(ctl_queue)
            if sz < ctl_pos:
                ctl_pos = 0
            if sz > ctl_pos:
                with open(ctl_queue, "r", encoding="utf-8", errors="ignore") as f:
                    f.seek(ctl_pos)
                    lines = f.read().splitlines()
                    ctl_pos = f.tell()
                for line in lines:
                    parts = line.strip().split()
                    if not parts:
                        continue
                    cmd = parts[0].lower()
                    if cmd == "brightness" and len(parts) >= 2:
                        try:
                            set_linux_brightness(int(parts[1]))
                        except ValueError:
                            pass
                    elif cmd == "volume" and len(parts) >= 2:
                        try:
                            set_linux_volume(int(parts[1]) / 100.0)
                        except ValueError:
                            pass
                    elif cmd == "mute":
                        subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"], capture_output=True, timeout=4)
                    elif cmd == "sleep":
                        toggle_screen_sleep(force_sleep=True)
                    elif cmd == "wake":
                        toggle_screen_sleep(force_sleep=False)
                    elif cmd == "reboot":
                        subprocess.run(["systemctl", "reboot"], capture_output=True, timeout=5)
                    elif cmd == "poweroff":
                        subprocess.run(["systemctl", "poweroff"], capture_output=True, timeout=5)
                    elif cmd == "wifi" and len(parts) >= 2:
                        sub = parts[1].lower()
                        if sub in ("on", "off"):
                            handle_wifi_cmd(iface, CMD_POWER, 1 if sub == "on" else 0, "", "")
                        elif sub == "disconnect":
                            handle_wifi_cmd(iface, CMD_DISASSOCIATE, 0, "", "")
                        elif sub == "scan":
                            handle_wifi_cmd(iface, CMD_SCAN, 0, "", "")
                        elif sub == "connect" and len(parts) >= 3:
                            ssid = parts[2]
                            psk = parts[3] if len(parts) >= 4 else ""
                            handle_wifi_cmd(iface, CMD_ASSOCIATE, 0, ssid, psk)
                    elif cmd == "perf" and len(parts) >= 2:
                        mode = parts[1].lower()
                        if mode in ("eco", "balanced", "boost", "turbo", "restore"):
                            subprocess.run(
                                ["sudo", "-n", "/usr/local/bin/macos-perf-tune", mode],
                                capture_output=True,
                                timeout=5,
                            )
                            print(f"host-bridge: perf profile -> {mode}", flush=True)
                    elif cmd == "bt" and len(parts) >= 2:
                        sub = parts[1].lower()
                        if sub in ("on", "off"):
                            subprocess.run(["bluetoothctl", "power", sub], capture_output=True, timeout=5)
                            print(f"host-bridge: bluetooth -> {sub}", flush=True)
                        elif sub == "scan":
                            subprocess.run(["bluetoothctl", "--timeout", "8", "scan", "on"], capture_output=True, timeout=12)
                            print("host-bridge: bluetooth scan done", flush=True)
                        elif sub in ("devices", "paired"):
                            args = ["bluetoothctl", "devices", "Paired"] if sub == "paired" else ["bluetoothctl", "devices"]
                            r = subprocess.run(args, capture_output=True, text=True, timeout=5)
                            print(f"host-bridge: bluetooth {sub}:\n{r.stdout.strip()}", flush=True)
                        elif sub in ("pair", "connect", "disconnect", "trust", "remove") and len(parts) >= 3:
                            mac = parts[2]
                            subprocess.run(["bluetoothctl", sub, mac], capture_output=True, timeout=10)
                            print(f"host-bridge: bluetooth {sub} {mac}", flush=True)
                    elif cmd == "airdrop" and len(parts) >= 2:
                        sub = parts[1].lower()
                        mac_dl = os.path.join(guest_root, "Users", "darwin", "Downloads")
                        os.makedirs(mac_dl, exist_ok=True)
                        if sub == "on":
                            subprocess.run(["sudo", "-n", "systemctl", "start", "owly"], capture_output=True, timeout=8)
                            print(f"host-bridge: owly AirDrop receiver started -> {mac_dl}", flush=True)
                        elif sub == "off":
                            subprocess.run(["sudo", "-n", "systemctl", "stop", "owly"], capture_output=True, timeout=8)
                            print("host-bridge: owly AirDrop receiver stopped", flush=True)
                        elif sub == "send" and len(parts) >= 3:
                            # Translate macOS guest path (e.g. /Users/darwin/Desktop/a.jpg) to host rootfs path
                            gpath = " ".join(parts[2:]).strip()
                            hpath = os.path.join(guest_root, gpath.lstrip("/")) if gpath.startswith("/") else gpath
                            if os.path.exists(hpath):
                                subprocess.Popen(["owly", "send", hpath], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                                print(f"host-bridge: owly AirDrop send -> {hpath}", flush=True)
                            else:
                                print(f"host-bridge: owly AirDrop send missing file: {hpath}", flush=True)
        except OSError:
            pass
        time.sleep(0.15)


_screen_lock = threading.Lock()
_screen_asleep = False
_saved_brightness_pct = 70


def get_linux_brightness_pct() -> int:
    try:
        r = subprocess.run(["brightnessctl", "-m"], capture_output=True, text=True, timeout=3)
        if r.returncode == 0 and r.stdout:
            # format: device,class,cur,pct%,max
            fields = r.stdout.strip().splitlines()[0].split(",")
            if len(fields) >= 4 and fields[3].endswith("%"):
                return max(0, min(100, int(fields[3][:-1])))
    except Exception:
        pass
    return 70


def toggle_screen_sleep(force_sleep=None):
    global _screen_asleep, _saved_brightness_pct
    with _screen_lock:
        target_sleep = (not _screen_asleep) if force_sleep is None else bool(force_sleep)
        if target_sleep and not _screen_asleep:
            cur = get_linux_brightness_pct()
            if cur >= 5:
                _saved_brightness_pct = cur
            set_linux_brightness(0)
            _screen_asleep = True
            print(f"host-bridge: screen sleep (saved brightness={_saved_brightness_pct}%)", flush=True)
        elif not target_sleep and _screen_asleep:
            set_linux_brightness(max(10, _saved_brightness_pct))
            _screen_asleep = False
            print(f"host-bridge: screen wake (brightness={_saved_brightness_pct}%)", flush=True)


def hardware_keys_loop():
    """Monitors Linux evdev hardware buttons (Power, Volume Up/Down, Keyboard Media/Brightness keys).

    Linux 64-bit struct input_event = <qqHHi (24 bytes): tv_sec, tv_usec, type, code, value.
    EV_KEY = 1; value: 1 = press, 2 = repeat.
    """
    EV_KEY = 1
    KEY_MUTE = 113
    KEY_VOLUMEDOWN = 114
    KEY_VOLUMEUP = 115
    KEY_POWER = 116
    KEY_BRIGHTNESSDOWN = 224
    KEY_BRIGHTNESSUP = 225

    target_names = (
        "pmic_pwrkey",
        "pmic_resin",
        "gpio-keys",
        "xiaomi",
        "keyboard",
        "consumer",
        "nanosic",
    )
    fds = {}
    for ev_path in sorted(glob.glob("/dev/input/event*")):
        ev_name = os.path.basename(ev_path)
        name_file = f"/sys/class/input/{ev_name}/device/name"
        dev_name = read_sysfs(name_file).lower()
        if any(t in dev_name for t in target_names):
            try:
                fd = os.open(ev_path, os.O_RDONLY | os.O_NONBLOCK)
                fds[fd] = (ev_path, dev_name)
            except OSError:
                pass
    if not fds:
        return
    print(
        "host-bridge: hardware keys active on "
        + ", ".join(f"{os.path.basename(p)}({n})" for p, n in fds.values()),
        flush=True,
    )
    ev_fmt = "<qqHHi"
    ev_sz = struct.calcsize(ev_fmt)
    try:
        while fds:
            rlist, _, _ = select.select(list(fds.keys()), [], [], 2.0)
            for fd in rlist:
                try:
                    data = os.read(fd, ev_sz * 32)
                except OSError:
                    os.close(fd)
                    fds.pop(fd, None)
                    continue
                for off in range(0, len(data) - (len(data) % ev_sz), ev_sz):
                    _, _, etype, code, val = struct.unpack_from(ev_fmt, data, off)
                    if etype != EV_KEY or val not in (1, 2):
                        continue
                    if code == KEY_VOLUMEUP:
                        subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "0"], capture_output=True, timeout=3)
                        subprocess.run(["wpctl", "set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", "5%+"], capture_output=True, timeout=3)
                        _vol_sync_event.set()
                    elif code == KEY_VOLUMEDOWN:
                        subprocess.run(["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "5%-"], capture_output=True, timeout=3)
                        _vol_sync_event.set()
                    elif code == KEY_MUTE and val == 1:
                        subprocess.run(["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"], capture_output=True, timeout=3)
                        _vol_sync_event.set()
                    elif code == KEY_BRIGHTNESSUP:
                        cur = get_linux_brightness_pct()
                        set_linux_brightness(min(100, cur + 10))
                    elif code == KEY_BRIGHTNESSDOWN:
                        cur = get_linux_brightness_pct()
                        set_linux_brightness(max(5, cur - 10))
                    elif code == KEY_POWER and val == 1:
                        toggle_screen_sleep()
    finally:
        for fd in list(fds.keys()):
            try:
                os.close(fd)
            except OSError:
                pass


def network_dns_lock_loop(guest_root: str):
    """Holds F_WRLCK on <home>/network-dns.lock and keeps network-dns synced so ikernel's
    NECP DNSAgent (used by Safari/WebKit/Network.framework) always trusts host DNS servers."""
    import fcntl
    home = os.path.abspath(os.path.join(guest_root, ".."))
    lock_path = os.path.join(home, "network-dns.lock")
    dns_path = os.path.join(home, "network-dns")
    lock_fd = None
    last_content = None
    try:
        lock_fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
        fcntl.lockf(lock_fd, fcntl.LOCK_EX)
        print(f"host-bridge: holding F_WRLCK on {lock_path}", flush=True)
    except OSError as e:
        print(f"host-bridge: failed to lock {lock_path}: {e}", flush=True)
        return
    try:
        while True:
            dns_list = []
            try:
                with open("/etc/resolv.conf", "r", encoding="utf-8", errors="ignore") as f:
                    for line in f:
                        m = re.match(r"^\s*nameserver\s+(\d+\.\d+\.\d+\.\d+)", line)
                        if m:
                            ip = m.group(1)
                            if not ip.startswith("127.") and ip not in dns_list:
                                dns_list.append(ip)
            except OSError:
                pass
            for fb in ("1.1.1.1", "8.8.8.8"):
                if fb not in dns_list and len(dns_list) < 3:
                    dns_list.append(fb)
            content = "\n".join(dns_list) + "\n"
            if content != last_content:
                try:
                    tmp = dns_path + ".tmp"
                    with open(tmp, "w", encoding="utf-8") as f:
                        f.write(content)
                    os.replace(tmp, dns_path)
                    last_content = content
                except OSError:
                    pass
            time.sleep(10.0)
    finally:
        if lock_fd is not None:
            try:
                os.close(lock_fd)
            except OSError:
                pass


def main() -> int:
    if len(sys.argv) < 3:
        print(f"Usage: {sys.argv[0]} <battery.sock> <wifi.sock> [guest_root]", file=sys.stderr)
        return 2
    batt_sock, wifi_sock = sys.argv[1], sys.argv[2]
    guest_root = sys.argv[3] if len(sys.argv) >= 4 else ""
    tb = threading.Thread(target=battery_loop, args=(batt_sock,), daemon=True)
    tw = threading.Thread(target=wifi_loop, args=(wifi_sock,), daemon=True)
    tk = threading.Thread(target=hardware_keys_loop, daemon=True)
    tb.start()
    tw.start()
    tk.start()
    if guest_root:
        vol_sock = os.path.abspath(os.path.join(guest_root, "..", "volume.sock"))
        threading.Thread(target=network_dns_lock_loop, args=(guest_root,), daemon=True).start()
        threading.Thread(target=notify_loop, args=(guest_root,), daemon=True).start()
        threading.Thread(target=volume_loop, args=(vol_sock,), daemon=True).start()
        threading.Thread(target=brightness_and_hostctl_loop, args=(guest_root,), daemon=True).start()
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
