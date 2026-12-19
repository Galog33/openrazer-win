"""Power and sidetone for the BlackShark V2 Pro (2020), receiver 1532:0528.

The request is documented in openrazer/openrazer#1280 (comment 1094116217).
The reply layout and charging-state limitations are corroborated by
HeyOkay/HaloBattery, Blackshark2020Protocol.cs, and
fuyue521/Wireless-Device-Battery-Monitor-CN, razer_headset.cpp.
The request and 50% / 3704 mV reply were checked on a Windows receiver.
This is a distinct 64-byte feature-report protocol, not the 2023 PA tunnel.
The power-saving captures attached to openrazer/openrazer#1280 show separate
enable and timeout fields, and a little-endian timeout in seconds.
"""
from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Optional

PID_WIRELESS = 0x0528
# The charging cable enumerates as a different HID device. HaloBattery's
# Blackshark2020Protocol and Battery Hub issue #320 identify it separately;
# headset control and battery queries use the wireless receiver.
PID_CHARGING_CABLE = 0x052E
REPORT_ID = 0xFF
REPORT_SIZE = 64
INTERFACE = 3
USAGE_PAGE = 0xFF00
USAGE = 0x0001
WAIT_SECONDS = 0.1
MAX_READS = 5

_REQUEST = bytes.fromhex("ff 0a 00 fd 04 12 f1 02 05")
_REPLY = bytes.fromhex("ff 0f 05 fe 12 04 1f 08 05")
_IDLE_REQUEST = bytes.fromhex("ff 0a 00 fd 04 12 f1 02 41")
_IDLE_REPLY = bytes.fromhex("ff 0c 05 fe 12 04 1f 05 41")
_IDLE_WRITE = bytes.fromhex("ff 0a 00 ff 04 12 f1 05 41")
IDLE_CHOICES = (0, 900, 1800, 2700, 3600)
SIDETONE_MAX = 100
SIDETONE_DEFAULT = 50
# Windows USBPcap captures of Synapse 4 changing the receiver's sidetone:
# 0/Off=0xc0, 1=0xc1, 5=0xc3, 10=0xc5, 25=0xcc, 50=0xd7,
# 75=0xe3, 90=0xea, 100=0xee. Synapse sends a single write without a GET.
# In the older public startup capture in issue #1280, GET_FEATURE after the
# write returned a stale reply to an earlier query. A targeted read-only
# request for this register also returned stale data on the Windows receiver.
_SIDETONE_WRITE = bytes.fromhex("ff 0a 00 ff 04 0e f1 05 01 04 00")
# The read-only receiver firmware query and its version string appear in the
# start-firmware-updater-only-dongle-firmware-version-1.00.13.pcapng capture
# attached to openrazer/openrazer#1280. Verified on the Windows receiver.
_FIRMWARE_REQUEST = bytes.fromhex("ff 19 00 fd 04 07 00 05 02 05 00 00")
_FIRMWARE_REPLY = bytes.fromhex("ff 1b 05 fe 07 04 0f 14 02")


@dataclass(frozen=True)
class BatteryStatus:
    state: int
    millivolts: int
    level: Optional[int]
    charging: Optional[bool]


def battery_request() -> bytes:
    return _REQUEST.ljust(REPORT_SIZE, b"\x00")


def battery_reply(report: bytes) -> Optional[BatteryStatus]:
    if len(report) != REPORT_SIZE or not report.startswith(_REPLY):
        return None
    state = report[11]
    voltage = int.from_bytes(report[12:14], "big")
    # On a real receiver, connecting the cable produced state 8 before
    # state 9. Both are on the charger; the raw level rose from 50 to 80
    # within seconds of connection, without a corresponding real charge.
    charging = True if state in (8, 9) else False if state in (1, 2, 3, 6) else None
    # The receiver can report an inflated level as soon as charging starts.
    level = report[14] if voltage and report[14] <= 100 and charging is not True else None
    return BatteryStatus(state, voltage, level, charging if voltage else None)


@dataclass(frozen=True)
class IdleStatus:
    enabled: bool
    seconds: int


def idle_request() -> bytes:
    return _IDLE_REQUEST.ljust(REPORT_SIZE, b"\x00")


def idle_reply(report: bytes) -> Optional[IdleStatus]:
    if len(report) != REPORT_SIZE or not report.startswith(_IDLE_REPLY):
        return None
    enabled, seconds = report[9], int.from_bytes(report[10:12], "little")
    if enabled not in (0, 1) or not 900 <= seconds <= 3600:
        return None
    return IdleStatus(bool(enabled), seconds)


def idle_write(status: IdleStatus) -> bytes:
    return (_IDLE_WRITE + bytes([status.enabled]) + status.seconds.to_bytes(2, "little")).ljust(
        REPORT_SIZE, b"\x00")


def sidetone_write(level: int) -> bytes:
    if not 0 <= level <= SIDETONE_MAX:
        raise ValueError("Sidetone level must be between 0 and 100")
    # Round up to one of the receiver's 46 nonzero gain steps.
    gain = 0xc0 + (46 * level + 99) // 100
    return (_SIDETONE_WRITE + bytes([gain])).ljust(REPORT_SIZE, b"\x00")


def firmware_request() -> bytes:
    return _FIRMWARE_REQUEST.ljust(REPORT_SIZE, b"\x00")


def firmware_reply(report: bytes) -> Optional[str]:
    if len(report) != REPORT_SIZE or not report.startswith(_FIRMWARE_REPLY):
        return None
    version = report[len(_FIRMWARE_REPLY):].split(b",", 1)[0].split(b"\x00", 1)[0]
    if not re.fullmatch(rb"[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}", version):
        return None
    return "v" + version.decode("ascii")
