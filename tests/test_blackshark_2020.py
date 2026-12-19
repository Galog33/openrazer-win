"""Battery support for the BlackShark V2 Pro receiver, tested against its HID protocol."""
import pytest

from openrazer_win.core.blackshark_2020 import BlackShark2020Device
from openrazer_win.core.device import DeviceError
from openrazer_win.core.manager import DeviceManager
from openrazer_win.core.persistence import Persistence
from openrazer_win.devices.recipes import NotSupported
from openrazer_win.hid.fake import FakeHidBackend, FakeRazerDevice
from openrazer_win.protocol import blackshark_2020 as protocol

CAPTURED = bytes.fromhex("ff 0f 05 fe 12 04 1f 08 05 03 05 01 0e 78 32 33").ljust(64, b"\x00")


@pytest.fixture
def rig(tmp_path):
    fake = FakeRazerDevice(0x0528, "BlackShark V2 Pro", headset=True)
    manager = DeviceManager(backend=FakeHidBackend([fake]),
                            persistence=Persistence(str(tmp_path / "p.json")), bluetooth=False)
    device, = manager.scan()
    device.channel.wait = 0
    yield device, fake
    manager.close()


def test_protocol_and_device_detection(rig):
    device, fake = rig
    assert isinstance(device, BlackShark2020Device)
    assert device.serial == "RZ15320528"
    caps = device.capabilities()
    assert caps["battery"] and caps["idle_time"] and "audio" not in caps
    assert caps["idle_time_choices"] == [0, 900, 1800, 2700, 3600]
    assert protocol.battery_request() == bytes.fromhex("ff 0a 00 fd 04 12 f1 02 05").ljust(64, b"\x00")
    assert device.get_battery_level() == 50
    assert device.is_charging() is False
    assert len(fake.feature_reports) == 1
    assert fake.feature_reports[0][0] == fake.headset_info


def test_captured_reply_and_invalid_values():
    status = protocol.battery_reply(CAPTURED)
    assert status.millivolts == 3704 and status.level == 50 and status.charging is False
    assert protocol.battery_reply(CAPTURED[:-1]) is None
    invalid = bytearray(CAPTURED)
    invalid[14] = 255
    assert protocol.battery_reply(invalid).level is None


def test_stale_reply_then_connected(rig):
    device, fake = rig
    fake.headset.replies = [bytes.fromhex("ff 01 00 fe 12 04 1f 08 05").ljust(64, b"\x00"), CAPTURED]
    assert device.get_battery_level() == 50
    assert len(fake.feature_reports) == 1


def test_charging_hides_unreliable_level(rig):
    device, fake = rig
    reply = bytearray(CAPTURED)
    reply[11] = 9
    reply[14] = 80
    fake.headset.reply = bytes(reply)
    with pytest.raises(DeviceError, match="unavailable"):
        device.get_battery_level()
    assert device.is_charging() is True


def test_offline_and_unsupported_writes(rig):
    device, fake = rig
    reply = bytearray(CAPTURED)
    reply[12:14] = bytes(2)
    fake.headset.reply = bytes(reply)
    with pytest.raises(DeviceError, match="off"):
        device.get_battery_level()
    with pytest.raises(NotSupported):
        device.set_sidetone(True)
    with pytest.raises(DeviceError, match="Choose"):
        device.set_idle_time(600)
    with pytest.raises(DeviceError, match="off"):
        device.set_idle_time(3600)
    assert len(fake.feature_reports) == 1


def test_sleep_timer_read_write_and_disable(rig):
    device, fake = rig
    assert device.get_idle_time() == 900
    device.set_idle_time(3600)
    command = bytes.fromhex("ff 0a 00 ff 04 12 f1 05 41 01 10 0e").ljust(64, b"\x00")
    assert command in [report for _, report in fake.feature_reports]
    assert device.get_idle_time() == 3600
    device.set_idle_time(0)
    assert device.get_idle_time() == 0
    assert fake.headset.idle_seconds == 3600
    command = bytes.fromhex("ff 0a 00 ff 04 12 f1 05 41 00 10 0e").ljust(64, b"\x00")
    assert command in [report for _, report in fake.feature_reports]


def test_sleep_timer_requires_readback(rig):
    device, fake = rig
    fake.headset.ignore_idle_writes = 1
    device.set_idle_time(3600)
    assert device.get_idle_time() == 3600
    fake.headset.ignore_idle_writes = 2
    with pytest.raises(DeviceError, match="did not confirm"):
        device.set_idle_time(900)
    assert device.get_idle_time() == 3600
