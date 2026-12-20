"""Battery, power saving and sidetone on the original BlackShark V2 Pro receiver."""
from __future__ import annotations

import logging
import time
from typing import Callable, Optional, TypeVar

from ..devices.recipes import NotSupported
from ..hid.base import HidError
from ..hid import equalizer_apo
from ..protocol import blackshark_2020 as protocol
from .blackshark import BlackSharkDevice
from .device import DeviceError
from .microphone_test import MAX_SECONDS, RETAIN_SECONDS

# Both battery RPCs read the same status report. Cache it briefly so the UI
# does not issue duplicate USB transactions for level and charging.
CACHE_SECONDS = 5.0
# The foreground watcher renews this lease every second. If Studio exits or
# loses the daemon, the ordinary hotplug poll restores the base curve.
PLAYBACK_EQ_LEASE_SECONDS = 5.0
logger = logging.getLogger(__name__)
Status = TypeVar("Status")
AUDIO_PROFILE_WRITES = (
    "set_playback_volume", "set_microphone_volume", "set_sidetone", "set_sidetone_level",
    "set_host_equalizer", "set_host_enhancement",
)


def validate_audio_profile(audio: dict) -> dict:
    """Validate settings without touching a receiver or a Windows endpoint."""
    if not isinstance(audio, dict) or set(audio) - {"playback_volume", "microphone_volume", "sidetone", "equalizers"}:
        raise HidError("Invalid headset audio profile")
    validated = {}
    for key in ("playback_volume", "microphone_volume"):
        if key in audio:
            value = audio[key]
            if type(value) is not int or not 0 <= value <= 100:
                raise HidError("Invalid profile " + key.replace("_", " "))
            validated[key] = value
    if "sidetone" in audio:
        sidetone = audio["sidetone"]
        if (not isinstance(sidetone, dict) or set(sidetone) != {"enabled", "level"}
                or type(sidetone.get("enabled")) is not bool or type(sidetone.get("level")) is not int
                or not 0 <= sidetone["level"] <= protocol.SIDETONE_MAX
                or sidetone["enabled"] and sidetone["level"] == 0):
            raise HidError("Invalid profile sidetone")
        validated["sidetone"] = dict(sidetone)
    if "equalizers" in audio:
        equalizers = audio["equalizers"]
        if not isinstance(equalizers, dict):
            raise HidError("Invalid profile equalizers")
        if set(equalizers) - set(equalizer_apo.PRESETS):
            raise HidError("Unknown profile equalizer direction")
        validated["equalizers"] = {}
        for direction, settings in equalizers.items():
            if not isinstance(settings, dict) or set(settings) - {"enabled", "preset", "bands", "enhancements"}:
                raise HidError("Invalid profile equalizer settings")
            effects = settings.get("enhancements", {})
            if not isinstance(effects, dict) or any(
                    not isinstance(effect, dict) or set(effect) != {"enabled", "strength"}
                    for effect in effects.values()):
                raise HidError("Invalid profile enhancement settings")
            validated["equalizers"][direction] = equalizer_apo.profile_settings(direction, settings)
    return validated


class AudioProfileRollbackError(DeviceError):
    """A failed switch also failed to restore at least one original setting."""


class BlackShark2020Device(BlackSharkDevice):
    def __init__(self, info, channel, persistence=None, microphone=None, playback=None, equalizer=None, microphone_test=None):
        super().__init__(info, channel, persistence)
        self.microphone = microphone
        self.playback = playback
        self.host_equalizer = equalizer
        self.microphone_test = microphone_test
        self._battery: Optional[protocol.BatteryStatus] = None
        self._battery_at = 0.0
        self._playback_override: Optional[dict] = None
        self._override_deadline: Optional[float] = None

    @property
    def serial(self) -> str:
        # The receiver has no USB serial; use a stable identifier.
        return "RZ{0:04X}{1:04X}".format(self.vid, self.pid)

    @property
    def firmware_version(self) -> str:
        with self._lock:
            if self._firmware is None:
                version = self._read_reply(protocol.firmware_request(), protocol.firmware_reply)
                if version is None:
                    raise DeviceError("No valid receiver firmware version reply")
                self._firmware = version
            return self._firmware

    def capabilities(self) -> dict:
        if self._capabilities is None:
            caps = dict(super().capabilities())
            caps.update(protocol="blackshark-2020", idle_time=True,
                        idle_time_requires_connection=True,
                        idle_time_max=protocol.IDLE_CHOICES[-1],
                        idle_time_choices=list(protocol.IDLE_CHOICES),
                        audio={"sidetone_max": protocol.SIDETONE_MAX,
                               "profiles": True,
                               "sidetone_readback": False,
                               "microphone_volume": self.microphone is not None,
                               "playback_volume": self.playback is not None,
                               "equalizer_presets": [],
                               "equalizer_frequencies": [],
                               "dongle_led_modes": []})
            if self.host_equalizer is not None:
                caps["audio"]["host_equalizer"] = equalizer_apo.capabilities()
                caps["audio"]["playback_eq_by_app"] = True
                caps["audio"]["host_enhancements"] = equalizer_apo.ENHANCEMENTS
            if self.microphone_test is not None:
                caps["audio"]["microphone_test"] = {"max_seconds": MAX_SECONDS, "retain_seconds": RETAIN_SECONDS}
            caps["transport"]["wait_us"] = int(self.channel.wait * 1_000_000)
            self._capabilities = caps
        return self._capabilities

    def _exchange(self, domain, command, payload=()):
        # The inherited HyperSpeed audio/setting methods use a different
        # protocol. Refuse them even if a caller invokes them directly.
        raise NotSupported("This command is not documented for this receiver")

    def get_audio(self) -> dict:
        with self._lock:
            if not self.is_headset_connected():
                if self.microphone_test is not None:
                    self.microphone_test.clear()
                return {"connected": False}
            enabled, level = self._sidetone_setting()
            audio = {"connected": True, "sidetone": enabled, "sidetone_level": level}
            if self.microphone is not None:
                try:
                    audio["microphone_volume"] = self.microphone.get_level()
                except HidError:
                    # The USB audio endpoint may be absent temporarily, though
                    # the HID receiver still answers its power/sidetone queries.
                    pass
            if self.playback is not None:
                try:
                    audio["playback_volume"] = self.playback.get_level()
                except HidError:
                    pass
            if self.host_equalizer is not None:
                audio["host_equalizer"] = {
                    direction: self.host_equalizer.status(direction) for direction in equalizer_apo.PRESETS
                }
            if self.microphone_test is not None:
                audio["microphone_test"] = self.microphone_test.status()
            return audio

    def get_microphone_test(self) -> dict:
        if self.microphone_test is None:
            raise NotSupported("The microphone test is unavailable")
        # Only the dedicated foreground test poll renews the recording lease.
        return self.microphone_test.status(keep_alive=True)

    def set_microphone_test(self, action: str) -> None:
        if self.microphone_test is None:
            raise NotSupported("The microphone test is unavailable")
        if action not in ("record", "play", "stop", "clear"):
            raise DeviceError("Choose record, play, stop or clear")
        with self._lock:
            if action in ("record", "play"):
                self._status()
            try:
                getattr(self.microphone_test, action)()
            except HidError as error:
                raise DeviceError(str(error)) from error

    def set_playback_eq_override(self, settings: Optional[dict]) -> bool:
        """Apply or renew a temporary playback EQ, independently of profiles."""
        if self.host_equalizer is None:
            raise NotSupported("The Windows equalizer is unavailable")
        with self._lock:
            try:
                if settings is None:
                    changed = self.host_equalizer.clear_playback_override()
                    self._playback_override = None
                    self._override_deadline = None
                    return changed
                desired = equalizer_apo.validate("playback", settings)
                changed = desired != self._playback_override
                if changed:
                    try:
                        self.host_equalizer.apply_playback_override(desired)
                    except OSError:
                        # A managed file may have been written before a second
                        # filesystem operation failed. Treat that lease as
                        # expired so maintenance can restore its base.
                        self._playback_override = None
                        self._override_deadline = time.monotonic()
                        raise
                    self._playback_override = desired
                self._override_deadline = time.monotonic() + PLAYBACK_EQ_LEASE_SECONDS
                return changed
            except OSError as error:
                raise DeviceError(str(error)) from error

    def expire_playback_eq(self) -> None:
        with self._lock:
            if self._override_deadline is not None and time.monotonic() >= self._override_deadline:
                try:
                    self.set_playback_eq_override(None)
                except DeviceError:
                    logger.warning("Could not restore the headset's base playback EQ", exc_info=True)
                    # Retry on the next maintenance poll, without extending an
                    # expired lease or applying the stale EQ again.

    def restore(self) -> None:
        # After a daemon restart the validated managed file may hold an old
        # foreground override. Restore its saved base without changing any
        # hardware setting or replaying sidetone.
        if self.host_equalizer is not None:
            with self._lock:
                try:
                    self.set_playback_eq_override(None)
                except DeviceError:
                    self._override_deadline = time.monotonic()
                    logger.warning("Could not restore the headset's base playback EQ at startup", exc_info=True)

    def close(self) -> None:
        with self._lock:
            if self._override_deadline is not None:
                try:
                    self.set_playback_eq_override(None)
                except DeviceError:
                    logger.warning("Could not restore the headset's base playback EQ on removal", exc_info=True)
        if self.microphone_test is not None:
            self.microphone_test.close()
        super().close()

    def set_host_equalizer(self, request: dict) -> None:
        if self.host_equalizer is None:
            raise NotSupported("The Windows equalizer is unavailable")
        if not isinstance(request, dict):
            raise DeviceError("Expected equalizer settings")
        with self._lock:
            self._status()
            try:
                self.host_equalizer.apply(request.get("direction"), request)
            except HidError as error:
                raise DeviceError(str(error)) from error

    def set_host_enhancement(self, request: dict) -> None:
        if self.host_equalizer is None:
            raise NotSupported("The Windows audio enhancements are unavailable")
        if not isinstance(request, dict):
            raise DeviceError("Expected audio enhancement settings")
        with self._lock:
            self._status()
            try:
                self.host_equalizer.apply_enhancement(request.get("direction"), request.get("name"), request)
            except HidError as error:
                raise DeviceError(str(error)) from error

    def audio_profile_snapshot(self, new=False) -> dict:
        """Only applied audio settings, independent of battery, timer and tests."""
        with self._lock:
            self._status()
            try:
                audio = {}
                if self.playback is not None:
                    audio["playback_volume"] = self.playback.get_level()
                if self.microphone is not None:
                    audio["microphone_volume"] = self.microphone.get_level()
                enabled, level = (False, protocol.SIDETONE_DEFAULT) if new else self._sidetone_setting()
                audio["sidetone"] = {"enabled": enabled, "level": level}
                if self.host_equalizer is not None:
                    equalizers = {}
                    for direction in equalizer_apo.PRESETS:
                        settings = self.host_equalizer.profile_state(direction)
                        if settings is not None:
                            equalizers[direction] = (equalizer_apo.profile_settings(direction, equalizer_apo.default_settings())
                                                     if new else settings)
                    if equalizers:
                        audio["equalizers"] = equalizers
                return audio
            except (HidError, OSError) as error:
                raise DeviceError(str(error)) from error

    def audio_profile_patch(self, method, args, kwargs) -> dict:
        """Read only the setting the user successfully changed, for the active profile."""
        with self._lock:
            try:
                if method == "set_playback_volume":
                    return {"playback_volume": self.playback.get_level()}
                if method == "set_microphone_volume":
                    return {"microphone_volume": self.microphone.get_level()}
                if method in ("set_sidetone", "set_sidetone_level"):
                    enabled, level = self._sidetone_setting()
                    return {"sidetone": {"enabled": enabled, "level": level}}
                request = args[0] if args else kwargs["request"]
                direction = request["direction"]
                settings = self.host_equalizer.profile_state(direction)
                if settings is not None:
                    return {"equalizers": {direction: settings}}
                raise HidError("The equalizer endpoint became unavailable")
            except (HidError, OSError) as error:
                raise DeviceError(str(error)) from error

    def apply_audio_profile(self, audio: dict) -> None:
        """Preflight a complete profile and restore the old settings on failure."""
        try:
            audio = validate_audio_profile(audio)
        except HidError as error:
            raise DeviceError(str(error)) from error
        with self._lock:
            self._status()
            previous = self.audio_profile_snapshot()
            operations = []
            try:
                # Apply complete APO directions before changing hardware
                # gain, with the playback volume written last.
                equalizers = audio.get("equalizers", {})
                for direction, desired in equalizers.items():
                    if self.host_equalizer is None:
                        raise HidError("Unknown or unavailable profile equalizer")
                    old = previous.get("equalizers", {}).get(direction)
                    if old is None:
                        raise HidError("The profile's equalizer endpoint is unavailable")
                    self.host_equalizer.prepare_profile(direction, desired)
                    if desired != old:
                        operations.append((lambda value, name=direction: self.host_equalizer.apply_profile(name, value),
                                           desired, old))
                if "sidetone" in audio:
                    desired = audio["sidetone"]
                    if desired != previous["sidetone"]:
                        operations.append((lambda value: self._set_sidetone(value["enabled"], value["level"]),
                                           desired, previous["sidetone"]))
                for key, setter in (("microphone_volume", self.set_microphone_volume),
                                    ("playback_volume", self.set_playback_volume)):
                    if key not in audio:
                        continue
                    value = audio[key]
                    if key not in previous:
                        raise HidError("Invalid or unavailable profile " + key.replace("_", " "))
                    if value != previous[key]:
                        operations.append((setter, value, previous[key]))
            except (HidError, OSError) as error:
                raise DeviceError(str(error)) from error
            if operations and self.microphone_test is not None:
                self.microphone_test.clear()
            attempted = []
            try:
                for setter, desired, old in operations:
                    attempted.append((setter, old))
                    setter(desired)
            except (HidError, OSError, DeviceError, NotSupported) as error:
                failed = []
                for setter, old in reversed(attempted):
                    try:
                        setter(old)
                    except (HidError, OSError, DeviceError, NotSupported) as rollback_error:
                        failed.append(str(rollback_error))
                if failed:
                    raise AudioProfileRollbackError("Audio profile failed and could not be fully restored: "
                                                    + str(error) + "; " + "; ".join(failed)) from error
                raise DeviceError("Audio profile could not be applied. Previous audio settings restored: "
                                  + str(error)) from error

    def set_playback_volume(self, level: int) -> None:
        level = int(level)
        if not 0 <= level <= 100:
            raise DeviceError("Playback level must be between 0 and 100")
        if self.playback is None:
            raise NotSupported("The headset playback endpoint is unavailable")
        with self._lock:
            self._status()
            try:
                self.playback.set_level(level)
            except HidError as error:
                raise DeviceError(str(error)) from error

    def set_microphone_volume(self, level: int) -> None:
        level = int(level)
        if not 0 <= level <= 100:
            raise DeviceError("Microphone level must be between 0 and 100")
        if self.microphone is None:
            raise NotSupported("The headset microphone endpoint is unavailable")
        with self._lock:
            self._status()
            try:
                self.microphone.set_level(level)
            except HidError as error:
                raise DeviceError(str(error)) from error

    def _sidetone_setting(self) -> tuple:
        saved = self.persistence.get_device_value(self.serial, "sidetone_2020", {})
        if isinstance(saved, dict):
            enabled, level = saved.get("enabled"), saved.get("level")
            if isinstance(enabled, bool) and type(level) is int and 0 <= level <= protocol.SIDETONE_MAX:
                return enabled and level > 0, level
        return False, protocol.SIDETONE_DEFAULT

    def _set_sidetone(self, enabled: bool, level: int) -> None:
        self._status()
        try:
            self.channel.send(protocol.sidetone_write(level if enabled else 0))
        except (HidError, OSError) as error:
            raise DeviceError(str(error)) from error
        # The receiver does not return a sidetone setting in its GET_FEATURE
        # response. Keep only the last successful request; never replay it on scan.
        self.persistence.set_device_value(self.serial, "sidetone_2020", {
            "enabled": enabled, "level": level,
        })

    def set_sidetone(self, enabled: bool) -> None:
        with self._lock:
            _, level = self._sidetone_setting()
            self._set_sidetone(bool(enabled), level or protocol.SIDETONE_DEFAULT)

    def set_sidetone_level(self, level: int) -> None:
        level = int(level)
        if not 0 <= level <= protocol.SIDETONE_MAX:
            raise DeviceError("Sidetone level must be between 0 and 100")
        with self._lock:
            self._set_sidetone(level > 0, level)

    def _read_reply(self, request: bytes, parse: Callable[[bytes], Optional[Status]]) -> Optional[Status]:
        # Another controller, such as Synapse, may replace the receiver's
        # pending report. A fresh query can recover from that stale reply.
        try:
            for _ in range(2):
                reply = self.channel.exchange(request, accept=lambda data: parse(data) is not None,
                                              max_reads=protocol.MAX_READS)
                status = parse(reply)
                if status is not None:
                    return status
        except (HidError, OSError) as error:
            raise DeviceError(str(error)) from error
        return None

    def _status(self) -> protocol.BatteryStatus:
        with self._lock:
            now = time.monotonic()
            if now - self._battery_at >= CACHE_SECONDS or not self._battery_at:
                self._battery = None
                try:
                    self._battery = self._read_reply(protocol.battery_request(), protocol.battery_reply)
                finally:
                    self._battery_at = time.monotonic()
            if self._battery is None or not self._battery.millivolts:
                raise DeviceError("{0} is off or did not return fresh battery status".format(self.name))
            return self._battery

    def get_battery_level(self) -> int:
        status = self._status()
        if status.level is None:
            raise DeviceError("Battery percentage unavailable (including while charging)")
        return status.level

    def is_charging(self) -> bool:
        status = self._status()
        if status.charging is None:
            raise DeviceError("Unknown battery power state")
        return status.charging

    def is_headset_connected(self) -> bool:
        try:
            self._status()
        except DeviceError:
            return False
        return True

    def _idle_status(self) -> protocol.IdleStatus:
        status = self._read_reply(protocol.idle_request(), protocol.idle_reply)
        if status is None:
            raise DeviceError("No valid sleep timer reply from the receiver")
        return status

    def get_idle_time(self) -> int:
        with self._lock:
            status = self._idle_status()
            return status.seconds if status.enabled else 0

    def set_idle_time(self, seconds: int) -> None:
        if seconds not in protocol.IDLE_CHOICES:
            raise DeviceError("Choose Off, 15, 30, 45 or 60 minutes")
        with self._lock:
            self._status()
            current = self._idle_status()
            # Disabling the feature leaves the remembered timeout intact.
            desired = protocol.IdleStatus(bool(seconds), int(seconds) if seconds else current.seconds)
            if current == desired:
                return
            try:
                # The write acknowledgement can contain the previous setting.
                # Read it independently and retry once, as seen in the captures.
                for _ in range(2):
                    self.channel.exchange(protocol.idle_write(desired))
                    if self._idle_status() == desired:
                        return
            except (HidError, OSError) as error:
                raise DeviceError(str(error)) from error
            raise DeviceError("The receiver did not confirm the requested sleep timer")
