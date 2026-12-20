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
ENHANCEMENTS = {
    "playback": ("bass_boost", "voice_clarity", "normalization"),
    "microphone": ("noise_suppression", "voice_clarity", "normalization", "voice_gate"),
}
DYNAMICS = ("normalization", "voice_gate", "noise_suppression")
DYNAMICS_PLUGIN = "OpenRazerDynamics.dll"
DYNAMICS_V2_PLUGIN = "OpenRazerDynamics2.dll"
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


def default_enhancements(direction: str) -> dict:
    return {name: {"enabled": False, "strength": 50} for name in ENHANCEMENTS[direction]}


def validate_enhancement(direction, name, setting):
    if not isinstance(direction, str) or direction not in ENHANCEMENTS:
        raise HidError("Unknown audio direction")
    if not isinstance(name, str) or name not in ENHANCEMENTS[direction]:
        raise HidError("Unknown audio enhancement")
    if (not isinstance(setting, dict) or type(setting.get("enabled")) is not bool
            or type(setting.get("strength")) is not int or not 0 <= setting["strength"] <= 100):
        raise HidError("Choose an enhancement state and strength between 0 and 100")
    return {"enabled": setting["enabled"], "strength": setting["strength"]}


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


def profile_settings(direction: str, settings: dict) -> dict:
    """Portable EQ/effect settings, without endpoint IDs or installation state."""
    eq = validate(direction, settings)
    effects = default_enhancements(direction)
    requested = settings.get("enhancements", {})
    if not isinstance(requested, dict):
        raise HidError("Invalid audio profile enhancements")
    for name, value in requested.items():
        effects[name] = validate_enhancement(direction, name, value)
    return dict(eq, enhancements=effects)


def endpoint_guid(endpoint_id: str) -> str:
    return "{" + str(uuid.UUID(endpoint_id.rsplit(".", 1)[-1].strip("{}"))) + "}"


def render_config(guid: str, settings: dict, direction="playback") -> bytes:
    """GraphicEQ interpolates between the specified gains in logarithmic frequency.

    Attenuate positive boosts by the highest gain for headroom within this EQ.
    """
    guid = "{" + str(uuid.UUID(guid.strip("{}"))) + "}"
    lines = [HEADER.decode("ascii").rstrip(), "# " + json.dumps(settings, separators=(",", ":")),
             "Device: " + guid, "Channel: all"]
    enhancements = settings.get("enhancements", default_enhancements(direction))
    strengths = {key: value["strength"] / 100 if value["enabled"] else 0
                 for key, value in enhancements.items()}
    headroom = 0
    filters = []
    # The profile's base curve stays in the same validated metadata. Only
    # the effective playback curve contributes filters and boost headroom.
    effective = settings.get("playback_override", settings)
    if effective["enabled"]:
        bands = effective["bands"]
        headroom += max(0, *bands)
        filters.append("GraphicEQ: " + "; ".join("{0} {1}".format(f, g) for f, g in zip(FREQUENCIES, bands)))
    bass = strengths.get("bass_boost", 0) * 9
    if bass:
        headroom += bass
        filters.append("Filter: ON LS Fc 100 Hz Gain {0:.4g} dB".format(bass))
    clarity = strengths.get("voice_clarity", 0)
    if clarity:
        # Presence and warmth are independent of the graphic EQ. Use
        # different curves for listening and microphone intelligibility.
        if direction == "microphone":
            headroom += 6 * clarity
            filters += ["Filter: ON LS Fc 150 Hz Gain {0:.4g} dB".format(-8 * clarity),
                        "Filter: ON PK Fc 3000 Hz Gain {0:.4g} dB Q 0.9".format(6 * clarity)]
        else:
            headroom += 5 * clarity
            filters += ["Filter: ON PK Fc 250 Hz Gain {0:.4g} dB Q 0.8".format(-3 * clarity),
                        "Filter: ON PK Fc 2600 Hz Gain {0:.4g} dB Q 0.9".format(5 * clarity)]
    if filters:
        lines += ["Preamp: {0:.4g} dB".format(-headroom if headroom else 0), *filters]
    normalize = strengths.get("normalization", 0)
    gate = enhancements.get("voice_gate", {"enabled": False, "strength": 50})
    noise = strengths.get("noise_suppression", 0)
    if normalize or gate["enabled"] or noise:
        # Noise reduction precedes the gate and leveler. Keep legacy saved
        # filters reproducible until a new dynamics effect is explicitly applied.
        use_v2 = settings.get("dynamics_version") == 2 or noise > 0
        plugin = DYNAMICS_V2_PLUGIN if use_v2 else DYNAMICS_PLUGIN
        line = 'VSTPlugin: Library "{0}" Level {1:.2f} Gate {2} Thresh {3:.2f}'.format(
            plugin, normalize, int(gate["enabled"]), gate["strength"] / 100)
        if use_v2:
            line += " Noise {0:.2f}".format(noise)
        lines.append(line)
    return ("\n".join(lines) + "\n").encode("ascii")


def _read_managed(direction, content):
    """Validate metadata and generated filters, including files from the older EQ-only build."""
    try:
        lines = content.splitlines()
        if not content.startswith(HEADER) or not lines[2].startswith(b"Device: "):
            raise ValueError("unrecognised managed file")
        guid = lines[2][8:].decode("ascii")
        metadata = json.loads(lines[1][2:])
        settings = validate(direction, metadata)
        if "enhancements" in metadata:
            allowed = set(ENHANCEMENTS[direction])
            if (not isinstance(metadata["enhancements"], dict)
                    or set(metadata["enhancements"]) not in (allowed, allowed - {"noise_suppression"})):
                raise ValueError("unexpected enhancement settings")
            settings["enhancements"] = {name: validate_enhancement(direction, name, value)
                                         for name, value in metadata["enhancements"].items()}
        if "dynamics_version" in metadata:
            if type(metadata["dynamics_version"]) is not int or metadata["dynamics_version"] != 2:
                raise ValueError("unknown dynamics version")
            settings["dynamics_version"] = 2
        if "playback_override" in metadata:
            if direction != "playback":
                raise ValueError("a game EQ must target playback")
            settings["playback_override"] = validate("playback", metadata["playback_override"])
        if content != render_config(guid, settings, direction):
            raise ValueError("managed filters were edited")
        return guid, settings
    except (ValueError, IndexError, TypeError, HidError) as error:
        raise HidError("The OpenRazer equalizer configuration was modified externally") from error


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


def _plugin_installed(name):
    import winreg
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\EqualizerAPO",
                        0, winreg.KEY_READ | winreg.KEY_WOW64_64KEY) as key:
        return (Path(winreg.QueryValueEx(key, "InstallPath")[0]) / "VSTPlugins" / name).is_file()


def _dynamics_installed():
    return _plugin_installed(DYNAMICS_PLUGIN)


def _dynamics_v2_installed():
    return _plugin_installed(DYNAMICS_V2_PLUGIN)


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

    def __init__(self, playback, microphone, config_directory=_config_directory, attached=_endpoint_attached,
                 dynamics_installed=_dynamics_installed, dynamics_v2_installed=_dynamics_v2_installed):
        self.endpoints = {"playback": playback, "microphone": microphone}
        self.config_directory = config_directory
        self.attached = attached
        self.dynamics_installed = dynamics_installed
        self.dynamics_v2_installed = dynamics_v2_installed

    def dynamics_ready(self):
        if self.noise_ready():
            return True
        try:
            return self.dynamics_installed()
        except (OSError, ImportError, ValueError):
            return False

    def noise_ready(self):
        try:
            return self.dynamics_v2_installed()
        except (OSError, ImportError, ValueError):
            return False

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
                stored_guid, settings = _read_managed(direction, content)
                if self._included(main.read_bytes(), managed) and stored_guid == guid:
                    state = settings
            except (OSError, ValueError, IndexError, HidError):
                pass
        effects = default_enhancements(direction)
        effects.update(state.get("enhancements", {}))
        return dict(state, status=availability, enhancements=effects,
                    dynamics_ready=self.dynamics_ready(), noise_ready=self.noise_ready())

    def profile_state(self, direction):
        """Read the actual managed profile settings, or None if APO is unavailable.

        A damaged managed file is an error rather than a default curve that
        would silently replace the user's saved profile.
        """
        availability, location = self._location(direction)
        if availability != "ready":
            return None
        main, managed, guid = location
        try:
            if managed.exists() and self._included(main.read_bytes(), managed):
                stored_guid, settings = _read_managed(direction, managed.read_bytes())
                if stored_guid == guid:
                    return profile_settings(direction, settings)
        except OSError as error:
            raise HidError("Could not read the Equalizer APO profile: " + str(error)) from error
        return profile_settings(direction, default_settings())

    def prepare_profile(self, direction, settings):
        """Validate all controls and prerequisites before any profile writes."""
        state = profile_settings(direction, settings)
        availability, location = self._location(direction)
        if availability != "ready":
            raise HidError("Attach Equalizer APO to the headset endpoint before applying this profile")
        main, managed, _ = location
        self._included(main.read_bytes(), managed)
        if managed.exists():
            _read_managed(direction, managed.read_bytes())
        effects = state["enhancements"]
        if effects.get("noise_suppression", {}).get("enabled") and not self.noise_ready():
            raise HidError("This profile requires the OpenRazer noise suppression component")
        if any(effects.get(name, {}).get("enabled") for name in DYNAMICS):
            if not self.dynamics_ready():
                raise HidError("This profile requires the OpenRazer dynamics component")
            if self.noise_ready():
                state["dynamics_version"] = 2
        return state

    def apply_profile(self, direction, settings):
        # A complete direction is one managed file and one APO reload, not
        # a succession of independent EQ and enhancement edits.
        self._apply(direction, complete=self.prepare_profile(direction, settings))

    def apply(self, direction, settings):
        settings = validate(direction, settings)
        self._apply(direction, eq=settings)

    def apply_playback_override(self, settings):
        """Store the base curve and a temporary effective playback curve together."""
        self._apply("playback", override=validate("playback", settings))

    def clear_playback_override(self):
        """Restore the base even when the receiver or APO attachment is absent."""
        try:
            _, managed = self._paths("playback")
        except (FileNotFoundError, ImportError):
            return False
        try:
            old = managed.read_bytes()
        except FileNotFoundError:
            return False
        if not old.startswith(HEADER):
            return False
        # A regular saved EQ never needs a write on startup or shutdown.
        if b'"playback_override"' not in old.split(b"\n", 2)[1]:
            return False
        guid, settings = _read_managed("playback", old)
        if "playback_override" not in settings:
            return False
        settings.pop("playback_override")
        _atomic_write(managed, render_config(guid, settings, "playback"), old)
        return True

    def apply_enhancement(self, direction, name, setting):
        setting = validate_enhancement(direction, name, setting)
        if name == "noise_suppression" and setting["enabled"] and not self.noise_ready():
            raise HidError("Install the OpenRazer noise suppression component first")
        if name in DYNAMICS and setting["enabled"] and not self.dynamics_ready():
            raise HidError("Install the OpenRazer dynamics component first")
        self._apply(direction, enhancement=(name, setting))

    def _apply(self, direction, eq=None, enhancement=None, complete=None, override=None):
        availability, location = self._location(direction)
        if availability != "ready":
            raise HidError("Install Equalizer APO and attach it to the headset endpoint first")
        main, managed, guid = location
        try:
            original = main.read_bytes()
            old = managed.read_bytes() if managed.exists() else None
            if old is not None and not old.startswith(HEADER):
                raise HidError("The managed equalizer filename is already in use")
            current = _read_managed(direction, old)[1] if old is not None else default_settings()
            if complete is not None:
                active_override = current.get("playback_override")
                current = dict(complete)
                if active_override is not None:
                    current["playback_override"] = active_override
            if override is not None:
                current["playback_override"] = override
            if eq is not None:
                current.update(eq)
            if enhancement is not None:
                name, setting = enhancement
                effects = default_enhancements(direction)
                effects.update(current.get("enhancements", {}))
                effects[name] = setting
                current["enhancements"] = effects
                if name in DYNAMICS and setting["enabled"]:
                    if self.noise_ready():
                        current["dynamics_version"] = 2
                    elif not effects.get("noise_suppression", {}).get("enabled"):
                        current.pop("dynamics_version", None)
                elif name == "noise_suppression" and not self.noise_ready() and self.dynamics_ready():
                    # Permit restoring the old gate/leveler when the upgraded
                    # component was removed and the user turns noise reduction off.
                    current.pop("dynamics_version", None)
            include = self._include(managed)
            prefix = BOM if original.startswith(BOM) else b""
            body = original[len(prefix):]
            if b"\x00" in body:
                raise HidError("The APO configuration must use a supported text encoding")
            # At the start of the configuration the default APO device and stage
            # scopes are intact. The include's scopes are restored by APO on return.
            included = self._included(original, managed)
            rendered = render_config(guid, current, direction)
            if rendered != old:
                _atomic_write(managed, rendered, old)
            if not included:
                _atomic_write(main, prefix + include + body, original)
        except OSError as error:
            raise HidError("Could not write Equalizer APO configuration: " + str(error)) from error
