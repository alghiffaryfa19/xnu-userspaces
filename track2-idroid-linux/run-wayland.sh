#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IKERNEL="$ROOT_DIR/work/runtime/bin/ikernel"
GPU_HOST="$ROOT_DIR/work/runtime/bin/gpu-host"
WAYLAND_DISP="$ROOT_DIR/work/runtime/bin/xnu-wayland-display"
IDROID_ROOT="$ROOT_DIR/work/idroid/root"
GPU_BACKEND="${IDROID_GPU_BACKEND:-turnip}"
DRM_NODE="${IDROID_DRM_NODE:-/dev/dri/renderD128}"
LOG_DIR="$ROOT_DIR/work/idroid/session"
PANEL_PORT="${IDROID_PANEL_PORT:-27042}"
REFRESH_HZ="${IDROID_HZ:-60}"
GPU_SOCK="${IDROID_GPU_SOCKET:-$LOG_DIR/gpu-host.sock}"

usage() {
  cat <<'EOF'
Usage: ./track2-idroid-linux/run-wayland.sh [OPTIONS] [IDROID_ROOT]

Options:
  --gpu-backend <turnip|nativemetal|sw>   Select GPU backend (default: turnip)
  --drm-node <PATH>                       DRM render node for nativemetal (default: /dev/dri/renderD128)
  --root <DIR>                            Path to prepared iDroid rootfs
  -h, --help                              Show this help
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --gpu-backend)
      GPU_BACKEND="${2:?missing value for --gpu-backend}"
      shift 2
      ;;
    --gpu-backend=*)
      GPU_BACKEND="${1#*=}"
      shift
      ;;
    --drm-node)
      DRM_NODE="${2:?missing value for --drm-node}"
      shift 2
      ;;
    --root)
      IDROID_ROOT="${2:?missing value for --root}"
      shift 2
      ;;
    --no-audio)
      IDROID_NO_AUDIO=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      IDROID_ROOT="$1"
      shift
      ;;
  esac
done

if [ "${IDROID_SW:-0}" = "1" ]; then
  GPU_BACKEND="sw"
fi

BUNDLE_RGFX="$IDROID_ROOT/System/Library/Extensions/reims-graphics.bundle"
BUNDLE_NM="$IDROID_ROOT/System/Library/Extensions/NativeAdrenoMetal.bundle"

mkdir -p "$LOG_DIR"

if [ ! -x "$IKERNEL" ]; then
  echo "ERROR: $IKERNEL not found. Run ./track2-idroid-linux/build-ikernel.sh first." >&2
  exit 1
fi
if [ ! -x "$WAYLAND_DISP" ]; then
  echo "ERROR: $WAYLAND_DISP not found." >&2
  exit 1
fi
if [ ! -d "$IDROID_ROOT/sbin" ] || [ ! -x "$IDROID_ROOT/sbin/launchd" ]; then
  echo "ERROR: Prepared iDroid iOS rootfs not found at $IDROID_ROOT" >&2
  echo "Prepare it with: ./track2-idroid-linux/prepare-rootfs.sh" >&2
  exit 1
fi

# Detect whether target rootfs is macOS vs iOS/iPadOS
IS_MACOS=0
if [ "${IDROID_POINTER_MODE:-}" = "mac" ] || \
   grep -q "macOS" "$IDROID_ROOT/System/Library/CoreServices/SystemVersion.plist" 2>/dev/null; then
  IS_MACOS=1
fi

# Auto-install NativeAdrenoMetal.bundle if requested (iOS flat layout only; macOS handled below)
if [ "$GPU_BACKEND" = "nativemetal" ] && [ "$IS_MACOS" = "0" ] && [ ! -f "$BUNDLE_NM/NativeAdrenoMetal" ]; then
  for cand in \
    "$ROOT_DIR/nativemetal-ios-bundle/NativeAdrenoMetal.bundle" \
    "$ROOT_DIR/NativeAdrenoMetal.bundle"; do
    if [ -f "$cand/NativeAdrenoMetal" ]; then
      echo "Installing NativeAdrenoMetal.bundle from $cand -> $BUNDLE_NM"
      rm -rf "$BUNDLE_NM"
      mkdir -p "$(dirname "$BUNDLE_NM")"
      cp -a "$cand" "$BUNDLE_NM"
      break
    fi
  done
fi

# Auto-install reims-graphics.bundle if requested

if [ "$GPU_BACKEND" = "turnip" ]; then
  if [ "$IS_MACOS" = "1" ]; then
    if [ ! -f "$BUNDLE_RGFX/Contents/MacOS/reims-graphics" ]; then
      for cand in \
        "$ROOT_DIR/reims-graphics-mac.bundle" \
        "$ROOT_DIR/reims-graphics-bundle/reims-graphics-mac.bundle" \
        "$ROOT_DIR/work/idroid-mac/reims-graphics-mac.bundle"; do
        if [ -f "$cand/Contents/MacOS/reims-graphics" ]; then
          echo "Installing macOS reims-graphics.bundle from $cand -> $BUNDLE_RGFX"
          rm -rf "$BUNDLE_RGFX"
          mkdir -p "$(dirname "$BUNDLE_RGFX")"
          cp -a "$cand" "$BUNDLE_RGFX"
          break
        fi
      done
    fi
  elif [ ! -f "$BUNDLE_RGFX/reims-graphics" ]; then
    for cand in \
      "$ROOT_DIR/reims-graphics.bundle" \
      "$ROOT_DIR/work/idroid/reims-graphics.bundle" \
      "$ROOT_DIR/reims-graphics-bundle/reims-graphics.bundle"; do
      if [ -f "$cand/reims-graphics" ]; then
        echo "Installing reims-graphics.bundle from $cand -> $BUNDLE_RGFX"
        rm -rf "$BUNDLE_RGFX"
        mkdir -p "$(dirname "$BUNDLE_RGFX")"
        cp -a "$cand" "$BUNDLE_RGFX"
        break
      fi
    done
  fi
fi

# Auto-install idroid-dns and iDroidAudio.driver if present
if [ ! -x "$IDROID_ROOT/usr/libexec/idroid-dns" ]; then
  if [ "$IS_MACOS" = "1" ]; then
    DNS_CANDS=(
      "$ROOT_DIR/idroid-helpers-bundle/idroid-dns-mac"
      "$ROOT_DIR/idroid-dns-mac"
    )
  else
    DNS_CANDS=(
      "$ROOT_DIR/idroid-helpers-bundle/idroid-dns"
      "$ROOT_DIR/idroid-dns"
      "$ROOT_DIR/work/idroid/idroid-dns"
    )
  fi
  for cand in "${DNS_CANDS[@]}"; do
    if [ -f "$cand" ]; then
      echo "Installing idroid-dns from $cand"
      mkdir -p "$IDROID_ROOT/usr/libexec"
      cp -f "$cand" "$IDROID_ROOT/usr/libexec/idroid-dns"
      chmod 0755 "$IDROID_ROOT/usr/libexec/idroid-dns"
      if [ -x "$ROOT_DIR/work/runtime/bin/fwprep" ]; then
        "$ROOT_DIR/work/runtime/bin/fwprep" job -root "$IDROID_ROOT"
      fi
      break
    fi
  done
fi

if [ "${IDROID_NO_AUDIO:-0}" = "1" ]; then
  if [ -d "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver" ]; then
    rm -rf "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver.disabled"
    mv "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver" \
       "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver.disabled"
  fi
else
  if [ -d "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver.disabled" ] && \
     [ ! -d "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver" ]; then
    mv "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver.disabled" \
       "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
  fi
  if [ "$IS_MACOS" = "1" ]; then
    if [ ! -f "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/Contents/MacOS/iDroidAudio" ]; then
      for cand in \
        "$ROOT_DIR/idroid-helpers-bundle/iDroidAudio-mac.driver" \
        "$ROOT_DIR/iDroidAudio-mac.driver"; do
        if [ -f "$cand/Contents/MacOS/iDroidAudio" ]; then
          echo "Installing macOS iDroidAudio.driver from $cand"
          mkdir -p "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL"
          rm -rf "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
          cp -a "$cand" "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
          chmod 0755 "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/Contents/MacOS/iDroidAudio"
          break
        fi
      done
    fi
  elif [ ! -f "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/iDroidAudio" ]; then
    for cand in \
      "$ROOT_DIR/idroid-helpers-bundle/iDroidAudio.driver" \
      "$ROOT_DIR/iDroidAudio.driver" \
      "$ROOT_DIR/work/idroid/iDroidAudio.driver"; do
      if [ -f "$cand/iDroidAudio" ]; then
        echo "Installing iDroidAudio.driver from $cand"
        mkdir -p "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL"
        rm -rf "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
        cp -a "$cand" "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
        chmod 0755 "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/iDroidAudio"
        break
      fi
    done
  fi
fi

# Sync host DNS config into guest rootfs
if [ -f /etc/resolv.conf ]; then
  mkdir -p "$IDROID_ROOT/etc" "$IDROID_ROOT/var/run"
  cp -f /etc/resolv.conf "$IDROID_ROOT/etc/resolv.conf" 2>/dev/null || true
  cp -f /etc/resolv.conf "$IDROID_ROOT/var/run/resolv.conf" 2>/dev/null || true
fi

LOG_FILE="$LOG_DIR/last-run.log"
GPU_LOG="$LOG_DIR/gpu-host.log"
: > "$LOG_FILE"

kill_all_by_exe() {
  local target
  target="$(readlink -f "$1" 2>/dev/null || echo "$1")"
  local pid exe
  for pid in /proc/[0-9]*; do
    pid="${pid#/proc/}"
    exe="$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)"
    case "$exe" in
      "$target"|"$target (deleted)"|"$target.new")
        kill -9 "$pid" 2>/dev/null || true
        ;;
    esac
  done
}

# Ensure no stale ikernel or gpu-host processes hold sockets or SQLite locks
kill_all_by_exe "$IKERNEL"
kill_all_by_exe "$GPU_HOST"
rm -f "$GPU_SOCK"

cleanup() {
  trap - EXIT INT TERM
  if [ -n "${DISP_PID:-}" ]; then
    kill -KILL "$DISP_PID" 2>/dev/null || true
  fi
  if [ -n "${AUDIO_PID:-}" ]; then
    kill -KILL "$AUDIO_PID" 2>/dev/null || true
  fi
  if [ -n "${VIDEO_PID:-}" ]; then
    kill -KILL "$VIDEO_PID" 2>/dev/null || true
  fi
  if [ -n "${BT_PID:-}" ]; then
    kill -TERM "$BT_PID" 2>/dev/null || true
  fi
  if [ -n "${BRIDGE_PID:-}" ]; then
    kill -KILL "$BRIDGE_PID" 2>/dev/null || true
  fi
  if [ -n "${GPU_PID:-}" ]; then
    kill -KILL "$GPU_PID" 2>/dev/null || true
  fi
  kill_all_by_exe "$IKERNEL"
  kill_all_by_exe "$GPU_HOST"
  rm -f "$GPU_SOCK"
  exit 0
}
trap cleanup EXIT INT TERM

GPU_ARGS=()
case "$GPU_BACKEND" in
  nativemetal)
    if [ "$IS_MACOS" = "1" ]; then
      if [ ! -f "$BUNDLE_NM/Contents/MacOS/NativeAdrenoMetal" ]; then
        for cand in \
          "$ROOT_DIR/NativeAdrenoMetal-mac.bundle" \
          "$ROOT_DIR/nativemetal-mac-bundle/NativeAdrenoMetal-mac.bundle" \
          "$ROOT_DIR/nativemetal-mac-bundle" \
          "$ROOT_DIR/work/idroid-mac/NativeAdrenoMetal-mac.bundle"; do
          if [ -f "$cand/Contents/MacOS/NativeAdrenoMetal" ]; then
            echo "Installing macOS NativeAdrenoMetal.bundle from $cand -> $BUNDLE_NM"
            rm -rf "$BUNDLE_NM"
            mkdir -p "$(dirname "$BUNDLE_NM")"
            cp -a "$cand" "$BUNDLE_NM"
            chmod 0755 "$BUNDLE_NM/Contents/MacOS/NativeAdrenoMetal"
            break
          fi
        done
      fi
      if [ ! -f "$BUNDLE_NM/Contents/MacOS/NativeAdrenoMetal" ]; then
        echo "ERROR: macOS NativeAdrenoMetal.bundle not found at $BUNDLE_NM" >&2
        exit 1
      fi
    elif [ ! -f "$BUNDLE_NM/NativeAdrenoMetal" ]; then
      echo "ERROR: NativeAdrenoMetal.bundle not found at $BUNDLE_NM" >&2
      exit 1
    fi
    : > "$IDROID_ROOT/System/Library/Extensions/NativeAdrenoMetal.publish"
    echo "GPU backend: NativeMetal (direct drm/msm on $DRM_NODE, zero Vulkan/Turnip)"
    if [ "$IS_MACOS" = "1" ]; then
      GPU_ARGS=(
        --gpu-nativemetal "$DRM_NODE"
        --gpu-not cameracaptured
        --gpu-not iconservicesagent
        --gpu-not ControlCenter
        --gpu-not Terminal
        --gpu-not "System Settings"
        --guest-env CA_DISABLE_PRECOMPILED_PIPELINES=1
        --guest-env CA_DISABLE_COMPRESSED_CG_IMAGES=1
      )
      if [ "${IDROID_UBWC_GMEM_CLEAR:-0}" = "1" ]; then
        GPU_ARGS+=(--guest-env NATIVE_METAL_ENABLE_A740_GMEM_CLEAR_UBWC=1)
      fi
      if [ "${IDROID_RB_DISABLE_GPU:-0}" = "1" ]; then
        GPU_ARGS+=(--guest-env RB_DISABLE_GPU=1)
      fi
    else
      GPU_ARGS=(
        --gpu-nativemetal "$DRM_NODE"
        --gpu-not cameracaptured
        --gpu-not SpringBoard
        --guest-env CA_DISABLE_PRECOMPILED_PIPELINES=1
        --guest-env CA_DISABLE_COMPRESSED_CG_IMAGES=1
        --guest-env RB_DISABLE_GPU=1
      )
    fi
    ;;
  turnip)
    if [ -x "$GPU_HOST" ] && { [ -f "$BUNDLE_RGFX/reims-graphics" ] || [ -f "$BUNDLE_RGFX/Contents/MacOS/reims-graphics" ]; }; then
      echo "GPU backend: Turnip (reims-vgpu / metal2vulkan on $GPU_SOCK)"
      : > "$GPU_LOG"
      LOCAL_ICD="$ROOT_DIR/work/runtime/lib/freedreno_icd.json"
      VK_ICD_DEFAULT="/usr/share/vulkan/icd.d/freedreno_icd.json"
      if [ -z "${VK_ICD_FILENAMES:-}" ]; then
        if [ -f "$LOCAL_ICD" ]; then
          export VK_ICD_FILENAMES="$LOCAL_ICD"
        elif [ -f "$VK_ICD_DEFAULT" ]; then
          export VK_ICD_FILENAMES="$VK_ICD_DEFAULT"
        fi
      fi
      echo "Using Vulkan ICD: ${VK_ICD_FILENAMES:-default} (TU_DEBUG=${TU_DEBUG:-noubwc})"
      HOME="$LOG_DIR" TMPDIR="$LOG_DIR" TU_DEBUG="${TU_DEBUG:-noubwc}" \
        "$GPU_HOST" -v ${IDROID_GPU_HOST_ARGS:-} "$GPU_SOCK" > "$GPU_LOG" 2>&1 &
      GPU_PID=$!
      i=0
      while [ "$i" -lt 100 ]; do
        if grep -q "listening on" "$GPU_LOG" 2>/dev/null; then
          break
        fi
        if ! kill -0 "$GPU_PID" 2>/dev/null; then
          echo "ERROR: gpu-host exited early. See $GPU_LOG:" >&2
          cat "$GPU_LOG" >&2
          exit 1
        fi
        sleep 0.1
        i=$((i + 1))
      done
      if ! grep -q "listening on" "$GPU_LOG" 2>/dev/null; then
        echo "ERROR: gpu-host did not become ready. See $GPU_LOG:" >&2
        cat "$GPU_LOG" >&2
        exit 1
      fi
      echo "gpu-host ready (log: $GPU_LOG)"
      GPU_ARGS=(
        --gpu "$GPU_SOCK"
        --gpu-not cameracaptured
        --guest-env CA_DISABLE_PRECOMPILED_PIPELINES=1
        --guest-env CA_DISABLE_COMPRESSED_CG_IMAGES=1
        --guest-env RB_DISABLE_GPU=1
        --guest-env CA_DISABLE_COMPUTE_BLUR=1
        --guest-env CA_DISABLE_BACKDROP_COMPUTE=1
      )
    else
      echo "WARNING: reims-graphics.bundle or gpu-host missing; falling back to CPU/software mode."
    fi
    ;;
  sw|cpu)
    echo "GPU backend: CPU/software rendering"
    ;;
  *)
    echo "ERROR: unknown --gpu-backend '$GPU_BACKEND' (expected: turnip, nativemetal, sw)" >&2
    exit 1
    ;;
esac

BATT_SOCK="$LOG_DIR/battery.sock"
WIFI_SOCK="$LOG_DIR/wifi.sock"
rm -f "$BATT_SOCK" "$WIFI_SOCK"
BRIDGE_ARGS=()
if [ -f "$ROOT_DIR/track2-idroid-linux/host-bridge.py" ] && command -v python3 >/dev/null 2>&1; then
  if [ "$IS_MACOS" = "1" ]; then
    # Ensure macOS Linux->macOS Notification Center agent & hostctl CLI are installed
    mkdir -p "$IDROID_ROOT/usr/local/bin" "$IDROID_ROOT/Library/LaunchAgents" "$IDROID_ROOT/private/var/db/idroid"
    chmod 0777 "$IDROID_ROOT/private/var/db/idroid"
    touch "$IDROID_ROOT/private/var/db/idroid/notify.queue" "$IDROID_ROOT/private/var/db/idroid/hostctl.queue"
    chmod 0666 "$IDROID_ROOT/private/var/db/idroid/notify.queue" "$IDROID_ROOT/private/var/db/idroid/hostctl.queue"
    cat > "$IDROID_ROOT/usr/local/bin/idroid-notify-agent" <<'EOF'
#!/bin/sh
QUEUE="/private/var/db/idroid/notify.queue"
touch "$QUEUE"
exec /usr/bin/tail -n 0 -F "$QUEUE" | while IFS="$(printf '\t')" read -r app title body; do
  [ -z "$title$body" ] && continue
  /usr/bin/osascript -e "display notification \"$body\" with title \"$title\" subtitle \"$app\"" >/dev/null 2>&1 &
done
EOF
    chmod 0755 "$IDROID_ROOT/usr/local/bin/idroid-notify-agent"
    cat > "$IDROID_ROOT/usr/local/bin/hostctl" <<'EOF'
#!/bin/sh
echo "$*" >> /private/var/db/idroid/hostctl.queue
EOF
    chmod 0755 "$IDROID_ROOT/usr/local/bin/hostctl"
    cat > "$IDROID_ROOT/Library/LaunchAgents/com.idroid.notifybridge.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>com.idroid.notifybridge</string>
	<key>ProgramArguments</key>
	<array>
		<string>/bin/sh</string>
		<string>/usr/local/bin/idroid-notify-agent</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
</dict>
</plist>
EOF
    chmod 0644 "$IDROID_ROOT/Library/LaunchAgents/com.idroid.notifybridge.plist"
    python3 "$ROOT_DIR/track2-idroid-linux/host-bridge.py" "$BATT_SOCK" "$WIFI_SOCK" "$IDROID_ROOT" >> "$LOG_FILE" 2>&1 < /dev/null &
  else
    python3 "$ROOT_DIR/track2-idroid-linux/host-bridge.py" "$BATT_SOCK" "$WIFI_SOCK" >> "$LOG_FILE" 2>&1 < /dev/null &
  fi
  BRIDGE_PID=$!
  BRIDGE_ARGS=(--battery-socket "$BATT_SOCK" --wifi-socket "$WIFI_SOCK")
fi

if [ "$IS_MACOS" = "1" ] && [ -f "$ROOT_DIR/idroid-audio-mac-driver/Contents/MacOS/iDroidAudio" ] && \
   [ ! -f "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/Contents/MacOS/iDroidAudio" ]; then
  mkdir -p "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL"
  cp -a "$ROOT_DIR/idroid-audio-mac-driver" "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver"
  chmod 0755 "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/Contents/MacOS/iDroidAudio"
fi

if [ "$IS_MACOS" = "1" ] && [ -f "$ROOT_DIR/idroid-dns-mac" ] && \
   [ ! -f "$IDROID_ROOT/System/Library/LaunchDaemons/dev.idroid.dns.plist" ]; then
  mkdir -p "$IDROID_ROOT/usr/libexec"
  cp -a "$ROOT_DIR/idroid-dns-mac" "$IDROID_ROOT/usr/libexec/idroid-dns"
  chmod 0755 "$IDROID_ROOT/usr/libexec/idroid-dns"
  if [ -x "$ROOT_DIR/work/runtime/bin/fwprep" ]; then
    "$ROOT_DIR/work/runtime/bin/fwprep" wifi -root "$IDROID_ROOT" || true
    "$ROOT_DIR/work/runtime/bin/fwprep" job -root "$IDROID_ROOT" || true
  fi
  # Fallback for newer macOS builds (e.g. 26C5035r) where fwprep job skips on unknown cache UUID
  if [ ! -f "$IDROID_ROOT/System/Library/LaunchDaemons/dev.idroid.dns.plist" ] && command -v python3 >/dev/null 2>&1; then
    python3 - "$IDROID_ROOT" <<'PY' || true
import pathlib, plistlib, sys
root = pathlib.Path(sys.argv[1])
cache_path = root / "System/Library/xpc/launchd.plist"
sys_ld = root / "System/Library/LaunchDaemons"
dns_plist = sys_ld / "dev.idroid.dns.plist"
mdns_plist = sys_ld / "com.apple.mDNSResponder.plist"
job = {
    "Label": "dev.idroid.dns",
    "ProgramArguments": ["/usr/libexec/idroid-dns"],
    "UserName": "root",
    "MachServices": {"com.apple.dnssd.service": True},
    "RunAtLoad": True,
    "KeepAlive": True,
}
if cache_path.exists():
    cache_path.chmod(0o644)
    doc = plistlib.loads(cache_path.read_bytes())
    lds = doc.get("LaunchDaemons", {})
    mdns_key = "/System/Library/LaunchDaemons/com.apple.mDNSResponder.plist"
    dns_key = "/System/Library/LaunchDaemons/dev.idroid.dns.plist"
    mdns = lds.get(mdns_key)
    if isinstance(mdns, dict) and isinstance(mdns.get("MachServices"), dict):
        mdns["MachServices"].pop("com.apple.dnssd.service", None)
    lds[dns_key] = job
    doc["LaunchDaemons"] = lds
    cache_path.write_bytes(plistlib.dumps(doc, fmt=plistlib.FMT_BINARY))
    cache_path.chmod(0o444)
    sys_ld.mkdir(parents=True, exist_ok=True)
    dns_plist.write_bytes(plistlib.dumps(job, fmt=plistlib.FMT_XML))
    dns_plist.chmod(0o444)
    if isinstance(mdns, dict) and mdns_plist.exists():
        mdns_plist.chmod(0o644)
        mdns_plist.write_bytes(plistlib.dumps(mdns, fmt=plistlib.FMT_XML))
        mdns_plist.chmod(0o444)
PY
  fi
fi

# Sync Linux IPv4 + DNS into macOS en0 (network-v4 + network-dns + SystemConfiguration/preferences.plist)
# so configd/IPMonitor sets PrimaryService=en0, clearing the Wi-Fi '!' badge while keeping DNS working.
if [ "$IS_MACOS" = "1" ] && command -v python3 >/dev/null 2>&1; then
  python3 - "$IDROID_ROOT" <<'PY' || true
import ipaddress, pathlib, plistlib, re, struct, subprocess, sys
root = pathlib.Path(sys.argv[1])
home = root.parent
out_addr = subprocess.run(["ip", "-4", "-o", "addr", "show", "scope", "global"], capture_output=True, text=True).stdout
out_route = subprocess.run(["ip", "-4", "route", "show", "default"], capture_output=True, text=True).stdout
gw_by_dev = {}
for line in out_route.splitlines():
    m = re.search(r"default via (\d+\.\d+\.\d+\.\d+) dev (\S+)", line)
    if m and m.group(2) not in gw_by_dev:
        gw_by_dev[m.group(2)] = m.group(1)
records = bytearray()
primary = None
for line in out_addr.splitlines():
    m = re.search(r"^\d+:\s+(\S+)\s+inet\s+(\d+\.\d+\.\d+\.\d+)/(\d+)", line)
    if not m:
        continue
    dev, ip_s, pfx_s = m.group(1), m.group(2), int(m.group(3))
    gw_s = gw_by_dev.get(dev)
    if not gw_s:
        continue
    net = ipaddress.IPv4Interface(f"{ip_s}/{pfx_s}")
    records += net.ip.packed + net.netmask.packed + ipaddress.IPv4Address(gw_s).packed + struct.pack("!I", 1)
    if primary is None:
        primary = (str(net.ip), str(net.netmask), gw_s)
if records:
    (home / "network-v4").write_bytes(bytes(records))
dns_list = []
try:
    for line in pathlib.Path("/etc/resolv.conf").read_text().splitlines():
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
if dns_list:
    (home / "network-dns").write_text("\n".join(dns_list) + "\n")

prefs_path = root / "Library/Preferences/SystemConfiguration/preferences.plist"
if primary and prefs_path.exists():
    ip_s, mask_s, gw_s = primary
    raw = prefs_path.read_bytes()
    fmt = plistlib.FMT_BINARY if raw.startswith(b"bplist") else plistlib.FMT_XML
    doc = plistlib.loads(raw)
    changed = False
    for svc in (doc.get("NetworkServices") or {}).values():
        if not isinstance(svc, dict):
            continue
        iface = svc.get("Interface") or {}
        if iface.get("DeviceName") != "en0":
            continue
        ipv4 = svc.get("IPv4") or {}
        method = ipv4.get("ConfigMethod", "")
        if method == "DHCP" or (method == "Manual" and ipv4.get("dev.idroid.auto") is True):
            want_ipv4 = {
                "ConfigMethod": "Manual",
                "Addresses": [ip_s],
                "SubnetMasks": [mask_s],
                "Router": gw_s,
                "dev.idroid.auto": True,
            }
            if ipv4 != want_ipv4:
                svc["IPv4"] = want_ipv4
                changed = True
            dns = svc.get("DNS")
            if not isinstance(dns, dict):
                dns = {}
                svc["DNS"] = dns
            if dns_list and (not dns.get("ServerAddresses") or dns.get("dev.idroid.auto-dns") == dns.get("ServerAddresses")):
                if dns.get("ServerAddresses") != dns_list:
                    dns["ServerAddresses"] = list(dns_list)
                    dns["dev.idroid.auto-dns"] = list(dns_list)
                    changed = True
    # Also register Setup:/Network/Service/dev.idroid.en0/DNS so real host/public resolvers
    # override idroid-dns's 127.0.0.1 State:/.../DNS for CLI tools (curl/git/brew) permanently.
    if dns_list:
        ns = doc.setdefault("NetworkServices", {})
        want_idroid_svc = {
            "DNS": {"ServerAddresses": list(dns_list)},
            "Interface": {"DeviceName": "en0", "Hardware": "AirPort", "Type": "Ethernet", "UserDefinedName": "Wi-Fi"},
            "UserDefinedName": "iDroid DNS",
        }
        if ns.get("dev.idroid.en0") != want_idroid_svc:
            ns["dev.idroid.en0"] = want_idroid_svc
            changed = True
        cur_set = str(doc.get("CurrentSet") or "")
        if cur_set.startswith("/Sets/"):
            set_id = cur_set[len("/Sets/"):]
            svc_links = (((doc.get("Sets") or {}).get(set_id) or {}).get("Network") or {}).setdefault("Service", {})
            want_link = {"__LINK__": "/NetworkServices/dev.idroid.en0"}
            if svc_links.get("dev.idroid.en0") != want_link:
                svc_links["dev.idroid.en0"] = want_link
                changed = True
    if changed:
        prefs_path.write_bytes(plistlib.dumps(doc, fmt=fmt))
PY
fi

# Auto-refresh macOS registry.bin once if AppleARMBacklight is missing (enables Control Center brightness slider)
if [ "$IS_MACOS" = "1" ] && [ -x "$ROOT_DIR/work/runtime/bin/fwprep" ] && \
   [ -f "$IDROID_ROOT/System/Library/Caches/idroid/registry.bin" ] && \
   ! grep -qa "AppleARMBacklight" "$IDROID_ROOT/System/Library/Caches/idroid/registry.bin" 2>/dev/null; then
  rm -f "$IDROID_ROOT/System/Library/Caches/idroid/registry.version" 2>/dev/null || true
  "$ROOT_DIR/work/runtime/bin/fwprep" registry -root "$IDROID_ROOT" || true
fi

# Ensure About This Mac / System Settings advertises MacBook Pro (MacBookPro18,3)
if [ "$IS_MACOS" = "1" ] && [ -f "$IDROID_ROOT/System/Library/Caches/idroid/registry.bin" ]; then
  python3 - "$IDROID_ROOT/System/Library/Caches/idroid/registry.bin" <<'PY' 2>/dev/null || true
import pathlib, sys
p = pathlib.Path(sys.argv[1])
b = p.read_bytes()
nb = b.replace(b"MacBook Air (M1, 2020)", b"MacBook Pro (14-inch)\x00").replace(b"MacBookAir10,1", b"MacBookPro18,3")
if nb != b:
    p.write_bytes(nb)
PY
fi

# Auto-apply 26C5035r dyld_shared_cache 4-byte patches (libmalloc xzone + CoreUI Settings icons)
if [ "$IS_MACOS" = "1" ] && [ -d "$IDROID_ROOT/System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld" ]; then
  python3 - "$IDROID_ROOT/System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld" <<'PY' 2>/dev/null || true
import os, pathlib, struct, sys
d = pathlib.Path(sys.argv[1])
for fname, off, old_i, new_i in [
    ("dyld_shared_cache_arm64e.01", 0x1aa8f74, 0x395aa108, 0x52800008),
    ("dyld_shared_cache_arm64e.03", 0x704fbe8, 0x1a9f551a, 0x5280001a),
]:
    p = d / fname
    if not p.exists():
        continue
    with open(p, "rb") as f:
        f.seek(off)
        cur = struct.unpack("<I", f.read(4))[0]
    if cur == old_i:
        os.chmod(p, 0o644)
        with open(p, "r+b") as f:
            f.seek(off)
            f.write(struct.pack("<I", new_i))
        os.chmod(p, 0o555)
PY
fi

# Auto-stage UniXNU Apple Services suite (Apple ID / iCloud / Mac App Store / Apple Music / AirPlay):
#   - libunixnu_ids_compat.dylib -> injected into identityservicesd (MessageProtection P-256/Kyber1024 + SEP-absent BAA)
#   - libunixnu_music_bridge.dylib -> injected into Music.app (EME+MSE playback out-of-the-box + FairPlay bridge)
#   - unixnu-corefp-helper -> optional native FairPlay daemon (/private/var/db/unixnu-corefp/lib/*.so)
#   - re-enables cloudd, apsd, fairplaydeviceidentityd, AirPlayXPCHelper in launchd.plist
if [ "$IS_MACOS" = "1" ] && [ -d "$ROOT_DIR/unixnu-apple-services" ] && command -v python3 >/dev/null 2>&1; then
  mkdir -p "$IDROID_ROOT/usr/lib" "$IDROID_ROOT/usr/libexec" "$IDROID_ROOT/private/var/ngpu/bin" "$IDROID_ROOT/private/var/db/unixnu-corefp/lib" "$IDROID_ROOT/private/var/db/unixnu-auth" "$IDROID_ROOT/Library/LaunchDaemons"
  if [ -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_ids_compat.dylib" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_ids_compat.dylib" "$IDROID_ROOT/usr/lib/libunixnu_ids_compat.dylib"
    chmod 0755 "$IDROID_ROOT/usr/lib/libunixnu_ids_compat.dylib"
  fi
  if [ -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_airdrop_compat.dylib" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_airdrop_compat.dylib" "$IDROID_ROOT/usr/lib/libunixnu_airdrop_compat.dylib"
    chmod 0755 "$IDROID_ROOT/usr/lib/libunixnu_airdrop_compat.dylib"
  fi
  if [ -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_music_bridge.dylib" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_music_bridge.dylib" "$IDROID_ROOT/usr/lib/libunixnu_music_bridge.dylib"
    chmod 0755 "$IDROID_ROOT/usr/lib/libunixnu_music_bridge.dylib"
  fi
  if [ -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_ios_auth_compat.dylib" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/lib/libunixnu_ios_auth_compat.dylib" "$IDROID_ROOT/usr/lib/libunixnu_ios_auth_compat.dylib"
    chmod 0755 "$IDROID_ROOT/usr/lib/libunixnu_ios_auth_compat.dylib"
  fi
  if [ -f "$ROOT_DIR/unixnu-apple-services/bin/unixnu-corefp-helper" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/bin/unixnu-corefp-helper" "$IDROID_ROOT/private/var/ngpu/bin/unixnu-corefp-helper"
    chmod 0755 "$IDROID_ROOT/private/var/ngpu/bin/unixnu-corefp-helper"
  fi
  if [ -f "$ROOT_DIR/unixnu-apple-services/bin/unixnu-anisetted" ]; then
    cp -f "$ROOT_DIR/unixnu-apple-services/bin/unixnu-anisetted" "$IDROID_ROOT/usr/libexec/unixnu-anisetted"
    chmod 0755 "$IDROID_ROOT/usr/libexec/unixnu-anisetted"
  fi
  python3 - "$IDROID_ROOT" "$ROOT_DIR/unixnu-apple-services" <<'PY' || true
import os, pathlib, plistlib, sys

root = pathlib.Path(sys.argv[1])
src = pathlib.Path(sys.argv[2])

def append_dyld(env_dict, dylib_path):
    cur = str(env_dict.get("DYLD_INSERT_LIBRARIES") or "").strip()
    parts = [p for p in cur.split(":") if p]
    if dylib_path not in parts:
        parts.append(dylib_path)
        env_dict["DYLD_INSERT_LIBRARIES"] = ":".join(parts)
        return True
    return False

# 1. Inject MusicBridge into Music.app/Contents/Info.plist (LSEnvironment)
for music_info in (
    root / "System/Applications/Music.app/Contents/Info.plist",
    root / "Applications/Music.app/Contents/Info.plist",
):
    if music_info.exists() and (root / "usr/lib/libunixnu_music_bridge.dylib").exists():
        raw = music_info.read_bytes()
        fmt = plistlib.FMT_BINARY if raw.startswith(b"bplist") else plistlib.FMT_XML
        doc = plistlib.loads(raw)
        ls_env = doc.setdefault("LSEnvironment", {})
        if isinstance(ls_env, dict) and append_dyld(ls_env, "/usr/lib/libunixnu_music_bridge.dylib"):
            music_info.chmod(0o644)
            music_info.write_bytes(plistlib.dumps(doc, fmt=fmt))

# 2. Patch launchd.plist: register org.unixnu.corefp-helper, inject ids_compat into identityservicesd,
#    and re-enable cloudd, apsd, fairplaydeviceidentityd, AirPlayXPCHelper if their plists exist.
cache_path = root / "System/Library/xpc/launchd.plist"
if cache_path.exists():
    raw = cache_path.read_bytes()
    doc = plistlib.loads(raw)
    changed = False
    lds = doc.setdefault("LaunchDaemons", {})
    las = doc.setdefault("LaunchAgents", {})

    # 2a. Register org.unixnu.corefp-helper & org.unixnu.anisetted (loopback Anisette-v3 on 127.0.0.1:6969)
    for daemon_plist, bin_rel in (
        ("org.unixnu.corefp-helper.plist", "private/var/ngpu/bin/unixnu-corefp-helper"),
        ("org.unixnu.anisetted.plist", "usr/libexec/unixnu-anisetted"),
    ):
        d_src = src / "daemons" / daemon_plist
        if d_src.exists() and (root / bin_rel).exists():
            d_job = plistlib.loads(d_src.read_bytes())
            d_key = f"/System/Library/LaunchDaemons/{daemon_plist}"
            if lds.get(d_key) != d_job:
                lds[d_key] = d_job
                changed = True
            for dst in (
                root / "Library/LaunchDaemons" / daemon_plist,
                root / "System/Library/LaunchDaemons" / daemon_plist,
            ):
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.write_bytes(plistlib.dumps(d_job, fmt=plistlib.FMT_XML))
                dst.chmod(0o644)

    # 2b. Re-enable Apple Services daemons/agents previously dropped by stock fwprep
    #     (fwprep moves dropped plists into LaunchDaemons.orig / LaunchAgents.orig)
    restore_svcs = [
        "com.apple.amsaccountsd.plist",
        "com.apple.amsengagementd.plist",
        "com.apple.cloudd.plist",
        "com.apple.apsd.plist",
        "com.apple.fairplaydeviceidentityd.plist",
        "com.apple.AirPlayXPCHelper.plist",
    ]
    if os.environ.get("IDROID_BT_NATIVE") == "1":
        restore_svcs.append("com.apple.bluetoothd.plist")
    for svc_name in restore_svcs:
        for folder, orig_folder in (("LaunchDaemons", "LaunchDaemons.orig"), ("LaunchAgents", "LaunchAgents.orig")):
            key = f"/System/Library/{folder}/{svc_name}"
            dst_p = root / f"System/Library/{folder}/{svc_name}"
            orig_p = root / f"System/Library/{orig_folder}/{svc_name}"
            src_p = dst_p if dst_p.exists() else orig_p
            if src_p.exists():
                if not dst_p.exists():
                    try:
                        dst_p.write_bytes(src_p.read_bytes())
                        dst_p.chmod(0o444)
                    except OSError:
                        pass
                if key not in lds:
                    try:
                        lds[key] = plistlib.loads(src_p.read_bytes())
                        changed = True
                    except Exception:
                        pass

    # 2c. Inject libunixnu_ids_compat.dylib into identityservicesd
    if (root / "usr/lib/libunixnu_ids_compat.dylib").exists():
        for bucket in (lds, las):
            for k, job in list(bucket.items()):
                if isinstance(job, dict) and "identityservicesd" in k:
                    env = job.setdefault("EnvironmentVariables", {})
                    if isinstance(env, dict) and append_dyld(env, "/usr/lib/libunixnu_ids_compat.dylib"):
                        changed = True
        for plist_rel in (
            "System/Library/LaunchAgents/com.apple.identityservicesd.plist",
            "System/Library/LaunchDaemons/com.apple.identityservicesd.plist",
        ):
            p = root / plist_rel
            if p.exists():
                praw = p.read_bytes()
                pfmt = plistlib.FMT_BINARY if praw.startswith(b"bplist") else plistlib.FMT_XML
                pdoc = plistlib.loads(praw)
                env = pdoc.setdefault("EnvironmentVariables", {})
                if isinstance(env, dict) and append_dyld(env, "/usr/lib/libunixnu_ids_compat.dylib"):
                    p.chmod(0o644)
                    p.write_bytes(plistlib.dumps(pdoc, fmt=pfmt))

    # 2d. Inject libunixnu_ios_auth_compat.dylib into Apple Auth / iCloud / App Store daemons
    #     so GSA requests carry valid Anisette-v3 headers from 127.0.0.1:6969 and avoid account locks.
    if (root / "usr/lib/libunixnu_ios_auth_compat.dylib").exists():
        auth_targets = (
            "com.apple.akd",
            "com.apple.cloudd",
            "com.apple.cdpd",
            "com.apple.apsd",
            "com.apple.appstoreagent",
            "com.apple.amsaccountsd",
            "com.apple.itunesstored",
        )
        for bucket in (lds, las):
            for k, job in list(bucket.items()):
                if isinstance(job, dict) and any(t in k for t in auth_targets):
                    env = job.setdefault("EnvironmentVariables", {})
                    if isinstance(env, dict) and append_dyld(env, "/usr/lib/libunixnu_ios_auth_compat.dylib"):
                        changed = True

    if changed:
        cache_path.chmod(0o644)
        cache_path.write_bytes(plistlib.dumps(doc, fmt=plistlib.FMT_BINARY))
        cache_path.chmod(0o444)
PY
fi

# Auto-enable macOS sshd on port 2222 (requires ikernel 0007 B_chroot no-op patch)
if [ "$IS_MACOS" = "1" ] && [ -x "$IDROID_ROOT/usr/sbin/sshd" ] && command -v python3 >/dev/null 2>&1; then
  chmod 0600 "$IDROID_ROOT/private/etc/ssh"/ssh_host_*_key 2>/dev/null || true
  if [ ! -f "$IDROID_ROOT/Library/LaunchDaemons/dev.idroid.sshd.plist" ] || \
     grep -q "UsePAM=no" "$IDROID_ROOT/Library/LaunchDaemons/dev.idroid.sshd.plist" 2>/dev/null; then
    python3 - "$IDROID_ROOT" <<'PY' || true
import pathlib, plistlib, sys
root = pathlib.Path(sys.argv[1])
job = {
    "Label": "dev.idroid.sshd",
    "ProgramArguments": [
        "/usr/sbin/sshd", "-D", "-p", "2222",
        "-o", "UsePAM=yes",
        "-o", "KbdInteractiveAuthentication=yes",
        "-o", "PasswordAuthentication=yes",
        "-o", "PermitRootLogin=yes",
        "-o", "StrictModes=no",
    ],
    "UserName": "root",
    "RunAtLoad": True,
    "KeepAlive": {"SuccessfulExit": False},
}
ld = root / "Library/LaunchDaemons"
ld.mkdir(parents=True, exist_ok=True)
p = ld / "dev.idroid.sshd.plist"
p.write_bytes(plistlib.dumps(job, fmt=plistlib.FMT_XML))
p.chmod(0o644)
cache_path = root / "System/Library/xpc/launchd.plist"
if cache_path.exists():
    cache_path.chmod(0o644)
    doc = plistlib.loads(cache_path.read_bytes())
    lds = doc.get("LaunchDaemons", {})
    lds["/System/Library/LaunchDaemons/dev.idroid.sshd.plist"] = job
    doc["LaunchDaemons"] = lds
    cache_path.write_bytes(plistlib.dumps(doc, fmt=plistlib.FMT_BINARY))
    cache_path.chmod(0o444)
    sys_p = root / "System/Library/LaunchDaemons/dev.idroid.sshd.plist"
    sys_p.write_bytes(plistlib.dumps(job, fmt=plistlib.FMT_XML))
    sys_p.chmod(0o444)
PY
  fi
fi

PANEL_SOCK="$IDROID_ROOT/../.ikernel-shm/panel.sock"
mkdir -p "$(dirname "$PANEL_SOCK")"
rm -f "$PANEL_SOCK" 2>/dev/null || true

# Start Qualcomm Iris V4L2 / FFmpeg hardware video decoder bridge if ffmpeg is installed
AVC_SOCK="$IDROID_ROOT/../avc.sock"
rm -f "$AVC_SOCK" 2>/dev/null || true
if [ "${IDROID_NO_VIDEO:-0}" != "1" ] && [ -f "$ROOT_DIR/track2-idroid-linux/video-bridge.py" ] && command -v ffmpeg >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
  python3 "$ROOT_DIR/track2-idroid-linux/video-bridge.py" "$AVC_SOCK" >> "$LOG_FILE" 2>&1 < /dev/null &
  VIDEO_PID=$!
  BRIDGE_ARGS+=(--avc-decoder --hevc-decoder --vp9-decoder --av1-decoder)
fi

# Optional native macOS Bluetooth HCI bridge (IDROID_BT_NATIVE=1 hands hci0 to macOS bluetoothd)
BT_SOCK="$IDROID_ROOT/../bt.sock"
rm -f "$BT_SOCK" 2>/dev/null || true
if [ "${IDROID_BT_NATIVE:-0}" = "1" ] && [ -f "$ROOT_DIR/track2-idroid-linux/bt-bridge.py" ] && command -v python3 >/dev/null 2>&1; then
  python3 "$ROOT_DIR/track2-idroid-linux/bt-bridge.py" "$BT_SOCK" "${IDROID_BT_HCI:-0}" >> "$LOG_FILE" 2>&1 < /dev/null &
  BT_PID=$!
  BRIDGE_ARGS+=(--bluetooth-socket "$BT_SOCK")
fi

setsid "$IKERNEL" \
  --root "$IDROID_ROOT" \
  --panel-port "$PANEL_PORT" \
  --panel-socket "$PANEL_SOCK" \
  --refresh "$REFRESH_HZ" \
  "${BRIDGE_ARGS[@]}" \
  "${GPU_ARGS[@]}" \
  ${IDROID_EXTRA_ARGS:-} \
  /sbin/launchd >> "$LOG_FILE" 2>&1 < /dev/null &
IK_PID=$!

DISP_EXTRA_ARGS=()
if [ "${IDROID_DIRECT_DRM:-0}" = "1" ]; then
  DISP_EXTRA_ARGS+=(--direct-drm)
  if [ -n "${IDROID_DRM_CARD:-}" ]; then
    DISP_EXTRA_ARGS+=(--drm-card "$IDROID_DRM_CARD")
  fi
elif [ "${IDROID_FULLSCREEN:-0}" != "1" ]; then
  DISP_EXTRA_ARGS+=(--floating)
fi

"$WAYLAND_DISP" \
  --proto idroid \
  --idroid-addr "${IDROID_PANEL_ADDR:-unix:$PANEL_SOCK}" \
  --width "${IDROID_WIDTH:-1170}" \
  --height "${IDROID_HEIGHT:-2532}" \
  --window-width "${IDROID_WIN_WIDTH:-340}" \
  --window-height "${IDROID_WIN_HEIGHT:-736}" \
  --buffer-scale "${IDROID_SCALE:-2}" \
  "${DISP_EXTRA_ARGS[@]}" \
  --hz "$REFRESH_HZ" >> "$LOG_FILE" 2>&1 < /dev/null &
DISP_PID=$!

if { [ -f "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/iDroidAudio" ] || \
     [ -f "$IDROID_ROOT/Library/Audio/Plug-Ins/HAL/iDroidAudio.driver/Contents/MacOS/iDroidAudio" ]; } && \
   command -v python3 >/dev/null 2>&1; then
  python3 "$ROOT_DIR/track2-idroid-linux/audio-player.py" "$((PANEL_PORT + 1))" >> "$LOG_FILE" 2>&1 < /dev/null &
  AUDIO_PID=$!
fi

echo "iDroid running [$GPU_BACKEND] (logs: $LOG_FILE). Press Ctrl+C or close the window to stop."
wait -n "$IK_PID" "$DISP_PID" 2>/dev/null || true
