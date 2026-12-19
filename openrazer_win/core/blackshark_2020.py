"""Battery and power saving on the original BlackShark V2 Pro receiver."""
from __future__ import annotations

import time
from typing import Optional

from ..devices.recipes import NotSupported
from ..hid.base import HidError
from ..protocol import blackshark_2020 as protocol
from .blackshark import BlackSharkDevice
from .device import DeviceError

# Both battery RPCs read the same status report. Cache it briefly so the UI
# does not issue duplicate USB transactions for level and charging.
CACHE_SECONDS = 5.0


class BlackShark2020Device(BlackSharkDevice):
    def __init__(self, info, channel, persistence=None):
        super().__init__(info, channel, persistence)
        self._battery: Optional[protocol.BatteryStatus] = None
        self._battery_at = 0.0

    @property
    def serial(self) -> str:
        # The receiver has no USB serial; use a stable identifier.
        return "RZ{0:04X}{1:04X}".format(self.vid, self.pid)

    @property
    def firmware_version(self) -> str:
        raise NotSupported("The original BlackShark firmware query is not documented")

    def capabilities(self) -> dict:
        if self._capabilities is None:
            caps = dict(super().capabilities())
            caps.pop("audio", None)
            caps.update(protocol="blackshark-2020", idle_time=True,
                        idle_time_max=protocol.IDLE_CHOICES[-1],
                        idle_time_choices=list(protocol.IDLE_CHOICES))
            caps["transport"]["wait_us"] = int(self.channel.wait * 1_000_000)
            self._capabilities = caps
        return self._capabilities

    def _exchange(self, domain, command, payload=()):
        # The inherited HyperSpeed audio/setting methods use a different
        # protocol. Refuse them even if a caller invokes them directly.
        raise NotSupported("This command is not documented for this receiver")

    def get_audio(self) -> dict:
        raise NotSupported("Audio settings are not documented for this receiver")

    def _status(self) -> protocol.BatteryStatus:
        with self._lock:
            now = time.monotonic()
            if now - self._battery_at >= CACHE_SECONDS or not self._battery_at:
                self._battery = None
                try:
                    report = self.channel.exchange(
                        protocol.battery_request(),
                        accept=lambda data: protocol.battery_reply(data) is not None,
                        max_reads=protocol.MAX_READS,
                    )
                    self._battery = protocol.battery_reply(report)
                except (HidError, OSError) as error:
                    raise DeviceError(str(error)) from error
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
        try:
            report = self.channel.exchange(
                protocol.idle_request(),
                accept=lambda data: protocol.idle_reply(data) is not None,
                max_reads=protocol.MAX_READS,
            )
        except (HidError, OSError) as error:
            raise DeviceError(str(error)) from error
        status = protocol.idle_reply(report)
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
