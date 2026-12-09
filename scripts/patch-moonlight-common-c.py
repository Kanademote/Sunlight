#!/usr/bin/env python3
"""Idempotently patch moonlight-common-c with Sunlight UDP tunnel port overrides."""

from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent
MCC_SRC = ROOT / "client" / "moonlight-common-c" / "moonlight-common-c" / "src"

LIMELIGHT_DECL = """
// Sunlight tunnel UDP port overrides: when non-zero, overrides the RTSP-negotiated
// server UDP ports before video/control/audio streams start.
void LiSetTunnelUdpPortOverrides(uint16_t videoPort, uint16_t controlPort, uint16_t audioPort);
void LiClearTunnelUdpPortOverrides(void);
"""

RTSP_FUNCS = """
static uint16_t g_TunnelVideoPortOverride = 0;
static uint16_t g_TunnelControlPortOverride = 0;
static uint16_t g_TunnelAudioPortOverride = 0;

void LiSetTunnelUdpPortOverrides(uint16_t videoPort, uint16_t controlPort, uint16_t audioPort) {
    g_TunnelVideoPortOverride = videoPort;
    g_TunnelControlPortOverride = controlPort;
    g_TunnelAudioPortOverride = audioPort;
}

void LiClearTunnelUdpPortOverrides(void) {
    g_TunnelVideoPortOverride = 0;
    g_TunnelControlPortOverride = 0;
    g_TunnelAudioPortOverride = 0;
}

"""

RTSP_PRE_AUDIO = """            if (g_TunnelAudioPortOverride != 0) {
                AudioPortNumber = g_TunnelAudioPortOverride;
                Limelog("Sunlight tunnel override Audio port (pre-notify): %u\\n", AudioPortNumber);
            }

            ret = notifyAudioPortNegotiationComplete();"""

RTSP_APPLY = """    if (g_TunnelVideoPortOverride != 0) {
        VideoPortNumber = g_TunnelVideoPortOverride;
        Limelog("Sunlight tunnel override Video port: %u\\n", VideoPortNumber);
    }
    if (g_TunnelControlPortOverride != 0) {
        ControlPortNumber = g_TunnelControlPortOverride;
        Limelog("Sunlight tunnel override Control port: %u\\n", ControlPortNumber);
    }
    if (g_TunnelAudioPortOverride != 0 && AudioPortNumber != g_TunnelAudioPortOverride) {
        AudioPortNumber = g_TunnelAudioPortOverride;
        Limelog("Sunlight tunnel override Audio port: %u\\n", AudioPortNumber);
    }

    ret = 0;"""


def patch_limelight_h(path: Path) -> None:
    text = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    if "LiSetTunnelUdpPortOverrides" in text:
        print(f"Already patched: {path}")
        return
    anchor = "#ifdef __cplusplus\n}\n#endif"
    idx = text.rfind(anchor)
    if idx == -1:
        raise RuntimeError(f"Could not find closing extern \"C\" anchor in {path}")
    updated = text[:idx] + LIMELIGHT_DECL.lstrip("\n") + "\n" + text[idx:]
    path.write_text(updated, encoding="utf-8")
    print(f"Patched: {path}")


def patch_rtsp_c(path: Path) -> None:
    text = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    changed = False

    if "LiSetTunnelUdpPortOverrides" not in text:
        sig_anchor = "int performRtspHandshake(PSERVER_INFORMATION serverInfo) {"
        if sig_anchor not in text:
            raise RuntimeError(f"Could not find performRtspHandshake anchor in {path}")
        text = text.replace(sig_anchor, RTSP_FUNCS.lstrip("\n") + sig_anchor, 1)

        ret_anchor = "    ret = 0;\n\nExit:"
        if ret_anchor not in text:
            raise RuntimeError(f"Could not find 'ret = 0; Exit:' anchor in {path}")
        text = text.replace(ret_anchor, RTSP_APPLY + "\n\nExit:", 1)
        changed = True

    if "Sunlight tunnel override Audio port (pre-notify)" not in text:
        audio_anchor = "            ret = notifyAudioPortNegotiationComplete();"
        if audio_anchor not in text:
            raise RuntimeError(f"Could not find notifyAudioPortNegotiationComplete anchor in {path}")
        text = text.replace(audio_anchor, RTSP_PRE_AUDIO, 1)
        changed = True

    if not changed:
        print(f"Already patched: {path}")
        return

    path.write_text(text, encoding="utf-8")
    print(f"Patched: {path}")


def main() -> int:
    limelight_h = MCC_SRC / "Limelight.h"
    rtsp_c = MCC_SRC / "RtspConnection.c"
    if not limelight_h.exists() or not rtsp_c.exists():
        print(f"moonlight-common-c sources not found under {MCC_SRC}", file=sys.stderr)
        return 1
    patch_limelight_h(limelight_h)
    patch_rtsp_c(rtsp_c)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
