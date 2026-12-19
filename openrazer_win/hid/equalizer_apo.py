"""Device-scoped Windows equalizers using an optional Equalizer APO installation.

Only the selected receiver's endpoint GUIDs enter the configuration. The user
installs and attaches the APO separately. No registry writes or installer calls.
"""
from __future__ import annotations

import json
import os
import tempfile
import uuid
from pathlib import Path

from .base import HidError

FREQUENCIES = (31, 63, 125, 250, 500, 1000, 2000, 4000, 8000, 16000)
FLAT = (0,) * len(FREQUENCIES)
PRESETS = {
    "playback": {
        "default": FLAT,
        "game": (-2, -1, 0, 0, 1, 1, 2, 2, 1, 0),
        "movie": (3, 3, 2, 1, 0, 0, 1, 2, 1, 0),
        "music": (2, 1, 0, 0, 0, 0, 0, 1, 1, 1),
        "custom": FLAT,
    },
    "microphone": {
        "default": FLAT,
        "mic_boost": (0, 0, 0, 1, 2, 3, 3, 2, 1, 0),
        "broadcast": (-4, -3, -1, 1, 1, 1, 2, 2, 1, -1),
        "conference": (-8, -5, -3, -1, 0, 2, 3, 2, 0, -4),
        "custom": FLAT,
    },
}
# Published Equalizer APO CLSIDs and endpoint effect property keys:
# https://github.com/mirror/equalizerapo/blob/master/helpers/RegistryHelper.h
# https://github.com/mirror/equalizerapo/blob/master/DeviceAPOInfo.cpp
APO_PRE = "{eacd2258-fcac-4ff4-b36d-419e924a6d79}"
APO_POST = "{ec1cc9ce-faed-4822-828a-82a81a6f018f}"
FX_KEY = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}"
DISABLED_KEY = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5"
HEADER = b"# OpenRazer BlackShark V2 Pro equalizer\n"
BOM = b"\xef\xbb\xbf"


def capabilities() -> dict:
    return {"frequencies": list(FREQUENCIES), "range": [-12, 12], "presets": PRESETS}


def default_settings() -> dict:
    return {"enabled": False, "preset": "default", "bands": list(FLAT)}


def validate(direction: str, settings: dict) -> dict:
    if not isinstance(direction, str) or direction not in PRESETS:
        raise HidError("Unknown equalizer direction")
    if not isinstance(settings, dict) or type(settings.get("enabled")) is not bool:
        raise HidError("Choose whether the equalizer is enabled")
    preset = settings.get("preset")
    if not isinstance(preset, str) or preset not in PRESETS[direction]:
        raise HidError("Unknown equalizer preset")
    bands = settings.get("bands")
    if (not isinstance(bands, list) or len(bands) != len(FREQUENCIES)
            or any(type(gain) is not int or not -12 <= gain <= 12 for gain in bands)):
        raise HidError("The equalizer needs ten integer gains between -12 and 12 dB")
    if preset != "custom" and tuple(bands) != PRESETS[direction][preset]:
        raise HidError("Modified preset bands must use Custom")
    return {"enabled": settings["enabled"], "preset": preset, "bands": list(bands)}


def endpoint_guid(endpoint_id: str) -> str:
    return "{" + str(uuid.UUID(endpoint_id.rsplit(".", 1)[-1].strip("{}"))) + "}"


def render_config(guid: str, settings: dict) -> bytes:
    """GraphicEQ interpolates between the specified gains in logarithmic frequency.

    Attenuate positive boosts by the highest gain for headroom within this EQ.
    """
    guid = "{" + str(uuid.UUID(guid.strip("{}"))) + "}"
    lines = [HEADER.decode("ascii").rstrip(), "# " + json.dumps(settings, separators=(",", ":")),
             "Device: " + guid, "Channel: all"]
    if settings["enabled"]:
        bands = settings["bands"]
        lines += ["Preamp: {0} dB".format(-max(0, *bands)),
                  "GraphicEQ: " + "; ".join("{0} {1}".format(f, g) for f, g in zip(FREQUENCIES, bands))]
    return ("\n".join(lines) + "\n").encode("ascii")


def _atomic_write(path: Path, content: bytes, previous: bytes = None) -> None:
    # Compare before replacing to catch a concurrent edit by the APO editor.
    fd, name = tempfile.mkstemp(prefix=".openrazer-", dir=str(path.parent))
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(content)
        if (path.read_bytes() if path.exists() else None) != previous:
            raise HidError("Equalizer APO configuration changed. Try applying again.")
        os.replace(name, path)
    finally:
        if os.path.exists(name):
            os.unlink(name)


def _config_directory():
    import winreg
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\EqualizerAPO",
                        0, winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        return Path(winreg.QueryValueEx(key, "ConfigPath")[0])


def _endpoint_attached(direction: str, guid: str) -> bool:
    import winreg
    kind = "Render" if direction == "playback" else "Capture"
    path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{0}\{1}\FxProperties".format(kind, guid)
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path, 0, winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        try:
            if winreg.QueryValueEx(key, DISABLED_KEY)[0]:
                return False
        except FileNotFoundError:
            pass
        for index in (1, 2, 5, 6, 7, 13, 14, 15):
            try:
                values = winreg.QueryValueEx(key, "{0},{1}".format(FX_KEY, index))[0]
            except FileNotFoundError:
                continue
            if isinstance(values, str):
                values = [values]
            if isinstance(values, list) and any(str(value).lower() in (APO_PRE, APO_POST) for value in values):
                return True
    return False


class EqualizerApo:
    """Apply one managed include per endpoint, preserving existing APO settings."""

    def __init__(self, playback, microphone, config_directory=_config_directory, attached=_endpoint_attached):
        self.endpoints = {"playback": playback, "microphone": microphone}
        self.config_directory = config_directory
        self.attached = attached

    def _paths(self, direction):
        directory = self.config_directory()
        return directory / "config.txt", directory / ("openrazer-blackshark-2020-" + direction + ".txt")

    def _location(self, direction):
        try:
            main, managed = self._paths(direction)
            if not main.is_file():
                return "missing", None
        except (OSError, ImportError, ValueError):
            return "missing", None
        try:
            guid = endpoint_guid(self.endpoints[direction].endpoint_id())
            if self.attached(direction, guid):
                return "ready", (main, managed, guid)
        except (OSError, HidError, ValueError):
            pass
        return "attach", None

    @staticmethod
    def _include(managed):
        return b"Include: " + managed.name.encode("ascii") + b"\n"

    @classmethod
    def _included(cls, body, managed):
        line = cls._include(managed).rstrip()
        lines = body.removeprefix(BOM).splitlines()
        if line not in lines:
            return False
        allowed = {b"Include: openrazer-blackshark-2020-" + direction.encode("ascii") + b".txt"
                   for direction in PRESETS}
        if lines.count(line) != 1 or any(entry not in allowed for entry in lines[:lines.index(line)]):
            raise HidError("Keep the OpenRazer includes at the start of the APO configuration")
        return True

    def status(self, direction):
        availability, location = self._location(direction)
        state = default_settings()
        if location:
            main, managed, guid = location
            try:
                content = managed.read_bytes()
                settings = validate(direction, json.loads(content.splitlines()[1][2:]))
                if self._included(main.read_bytes(), managed) and content == render_config(guid, settings):
                    state = settings
            except (OSError, ValueError, IndexError, HidError):
                pass
        return dict(state, status=availability)

    def apply(self, direction, settings):
        settings = validate(direction, settings)
        availability, location = self._location(direction)
        if availability != "ready":
            raise HidError("Install Equalizer APO and attach it to the headset endpoint first")
        main, managed, guid = location
        try:
            original = main.read_bytes()
            old = managed.read_bytes() if managed.exists() else None
            if old is not None and not old.startswith(HEADER):
                raise HidError("The managed equalizer filename is already in use")
            include = self._include(managed)
            prefix = BOM if original.startswith(BOM) else b""
            body = original[len(prefix):]
            if b"\x00" in body:
                raise HidError("The APO configuration must use a supported text encoding")
            # At the start of the configuration the default APO device and stage
            # scopes are intact. The include's scopes are restored by APO on return.
            included = self._included(original, managed)
            _atomic_write(managed, render_config(guid, settings), old)
            if not included:
                _atomic_write(main, prefix + include + body, original)
        except OSError as error:
            raise HidError("Could not write Equalizer APO configuration: " + str(error)) from error
