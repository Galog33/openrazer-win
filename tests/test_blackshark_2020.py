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
    assert caps["battery"] and caps["idle_time"]
    assert caps["idle_time_requires_connection"] is True
    assert caps["audio"]["sidetone_max"] == 100
    assert caps["audio"]["sidetone_readback"] is False
    assert caps["audio"]["playback_volume"] is True
    assert len(caps["audio"]["host_equalizer"]["frequencies"]) == 10
    assert "microphone_mute_readback" not in caps["audio"]
    assert "microphone_muted" not in device.get_audio()
    assert caps["audio"]["playback_eq_by_app"] is True
    assert caps["idle_time_choices"] == [0, 900, 1800, 2700, 3600]
    assert protocol.battery_request() == bytes.fromhex("ff 0a 00 fd 04 12 f1 02 05").ljust(64, b"\x00")
    assert device.get_battery_level() == 50
    assert device.is_charging() is False
    assert len(fake.feature_reports) == 1
    assert fake.feature_reports[0][0] == fake.headset_info


def test_host_equalizer_independent_of_headset_controls(rig):
    device, fake = rig
    bands = [-6, -6, 0, 0, 0, 0, 0, 0, 0, 0]
    device.set_host_equalizer({"direction": "playback", "enabled": True, "preset": "custom", "bands": bands})
    audio = device.get_audio()["host_equalizer"]
    assert {key: audio["playback"][key] for key in ("enabled", "preset", "bands", "status")} == {
        "enabled": True, "preset": "custom", "bands": bands, "status": "ready"}
    assert audio["microphone"]["enabled"] is False
    assert fake.headset.sidetone_gain == 0xc0
    device.set_host_enhancement({"direction": "playback", "name": "bass_boost", "enabled": True, "strength": 70})
    assert device.get_audio()["host_equalizer"]["playback"]["enhancements"]["bass_boost"]["strength"] == 70
    assert device.get_audio()["host_equalizer"]["playback"]["bands"] == bands
    assert not device.get_audio()["host_equalizer"]["microphone"]["enhancements"]["voice_clarity"]["enabled"]
    with pytest.raises(DeviceError):
        device.set_host_equalizer({"direction": "microphone", "enabled": True, "preset": "game", "bands": bands})


def test_charging_interface_requires_receiver_without_a_duplicate_device(tmp_path):
    from openrazer_win.daemon.server import DaemonService
    cable = FakeRazerDevice(protocol.PID_CHARGING_CABLE, "Razer BlackShark V2 Pro")
    receiver = FakeRazerDevice(protocol.PID_WIRELESS, "Razer BlackShark V2 Pro", headset=True)
    backend = FakeHidBackend([cable])
    manager = DeviceManager(backend=backend, persistence=Persistence(str(tmp_path / "p.json")), bluetooth=False)
    service = DaemonService.__new__(DaemonService)
    service.manager = manager
    try:
        assert manager.scan() == []
        assert manager.unsupported == []
        assert service.rpc_unsupported() == [{"pid": 0x052E, "product": "Razer BlackShark V2 Pro (2020)", "reason": "receiver"}]
        backend.add(receiver)
        device, = manager.scan()
        assert device.pid == protocol.PID_WIRELESS
        assert service.rpc_unsupported() == []
        backend.remove(receiver)
        assert manager.scan() == []
        assert service.rpc_unsupported()[0]["reason"] == "receiver"
        assert not cable.feature_reports
    finally:
        manager.close()


def test_captured_reply_and_invalid_values():
    status = protocol.battery_reply(CAPTURED)
    assert status.millivolts == 3704 and status.level == 50 and status.charging is False
    assert protocol.battery_reply(CAPTURED[:-1]) is None
    invalid = bytearray(CAPTURED)
    invalid[14] = 255
    assert protocol.battery_reply(invalid).level is None


def test_firmware_version_and_cache(rig):
    device, fake = rig
    assert protocol.firmware_request() == bytes.fromhex("ff 19 00 fd 04 07 00 05 02 05 00 00").ljust(64, b"\x00")
    assert device.firmware_version == "v1.00.13"
    assert device.firmware_version == "v1.00.13"
    assert len(fake.feature_reports) == 1
    assert protocol.firmware_reply(CAPTURED) is None
    malformed = (bytes.fromhex("ff 1b 05 fe 07 04 0f 14 02") + b"not a version").ljust(64, b"\x00")
    assert protocol.firmware_reply(malformed) is None


def test_stale_reply_then_connected(rig):
    device, fake = rig
    fake.headset.replies = [bytes.fromhex("ff 01 00 fe 12 04 1f 08 05").ljust(64, b"\x00"), CAPTURED]
    assert device.get_battery_level() == 50
    assert len(fake.feature_reports) == 1


def test_stale_reply_needs_a_fresh_query(rig):
    device, fake = rig
    stale = bytes.fromhex("ff 01 00 fe 12 04 1f 08 05").ljust(64, b"\x00")
    fake.headset.replies = [stale] * protocol.MAX_READS + [CAPTURED]
    assert device.get_battery_level() == 50
    assert len(fake.feature_reports) == 2


def test_sleep_timer_after_headset_reconnects(rig):
    device, fake = rig
    assert device.is_headset_connected()
    assert device.get_idle_time() == 900
    fake.headset.reply = bytes.fromhex("ff 01 00 fe 12 04 1f 08 05").ljust(64, b"\x00")
    device._battery_at = 0
    assert not device.is_headset_connected()
    with pytest.raises(DeviceError, match="off"):
        device.set_idle_time(1800)
    # The receiver remains enumerated; the headset can report a different
    # timer after it becomes reachable again.
    fake.headset.reply = CAPTURED
    fake.headset.idle_seconds = 3600
    device._battery_at = 0
    assert device.is_headset_connected()
    assert device.get_idle_time() == 3600


@pytest.mark.parametrize("state,raw_level", [(8, 50), (9, 80)])
def test_charging_hides_unreliable_level(rig, state, raw_level):
    device, fake = rig
    reply = bytearray(CAPTURED)
    reply[9:12] = bytes([5, 3, state])
    reply[14] = raw_level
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
        device.set_equalizer_preset("game")
    with pytest.raises(DeviceError, match="off"):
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


@pytest.mark.parametrize("level,gain", [(0, 0xc0), (1, 0xc1), (5, 0xc3), (10, 0xc5),
                                        (25, 0xcc), (50, 0xd7), (75, 0xe3), (90, 0xea), (100, 0xee)])
def test_sidetone_captured_gain(level, gain):
    assert protocol.sidetone_write(level) == (
        bytes.fromhex("ff 0a 00 ff 04 0e f1 05 01 04 00") + bytes([gain])).ljust(64, b"\x00")


def test_sidetone_uses_last_requested_setting_and_restores_level(rig):
    device, fake = rig
    audio = device.get_audio()
    assert {key: audio[key] for key in ("connected", "sidetone", "sidetone_level", "microphone_volume", "playback_volume")} == {
        "connected": True, "sidetone": False, "sidetone_level": 50, "microphone_volume": 100, "playback_volume": 100}
    assert len(fake.feature_reports) == 1  # discovering the controls must not change the setting
    device.set_sidetone_level(75)
    assert fake.headset.sidetone_gain == 0xe3
    assert device.get_audio()["sidetone_level"] == 75
    device.set_sidetone(False)
    assert fake.headset.sidetone_gain == 0xc0
    assert not device.get_audio()["sidetone"]
    assert device.get_audio()["sidetone_level"] == 75
    device.set_sidetone(True)
    assert fake.headset.sidetone_gain == 0xe3
    assert device.get_audio()["sidetone"]
    with pytest.raises(DeviceError, match="between 0 and 100"):
        device.set_sidetone_level(101)
    assert fake.headset.sidetone_gain == 0xe3


def test_sidetone_cli_uses_zero_as_off_and_has_no_equalizer(capsys):
    from openrazer_win.cli import _set_headset, _show_headset
    from openrazer_win.client import DeviceManager as Client
    fake = FakeRazerDevice(0x0528, "BlackShark V2 Pro", headset=True)
    with Client(direct=True, hid_backend=FakeHidBackend([fake])) as manager:
        device, = manager.devices
        _set_headset(device, "sidetone", "25")
        assert fake.headset.sidetone_gain == 0xcc
        _set_headset(device, "sidetone", "0")
        assert fake.headset.sidetone_gain == 0xc0
        _set_headset(device, "mic-volume", "81")
        assert fake.headset.microphone_level == 81
        _set_headset(device, "output-volume", "64")
        assert fake.headset.playback.level == 64
        _show_headset(device)
    output = capsys.readouterr().out
    assert "off (last requested value" in output
    assert "mic volume  81%" in output
    assert "output volume  64%" in output
    assert "equalizer" not in output


def test_headset_cli_shows_other_settings_while_charging(capsys):
    from openrazer_win.cli import _show_headset
    from openrazer_win.client import DeviceManager as Client
    fake = FakeRazerDevice(0x0528, "BlackShark V2 Pro", headset=True)
    fake.headset.reply = bytes.fromhex("ff 0f 05 fe 12 04 1f 08 05 05 03 09 0f 70 50 33").ljust(64, b"\x00")
    with Client(direct=True, hid_backend=FakeHidBackend([fake])) as manager:
        device, = manager.devices
        _show_headset(device)
    output = capsys.readouterr().out
    assert "charging (percentage unavailable)" in output
    assert "mic volume  100%" in output
    assert "turns off" in output


def test_microphone_gain_readback_and_invalid_level(rig):
    device, fake = rig
    assert device.capabilities()["audio"]["microphone_volume"]
    assert device.get_audio()["microphone_volume"] == 100
    device.set_microphone_volume(81)
    assert fake.headset.microphone_level == 81
    assert device.get_audio()["microphone_volume"] == 81
    with pytest.raises(DeviceError, match="between 0 and 100"):
        device.set_microphone_volume(101)
    assert fake.headset.microphone_level == 81


def test_output_level_is_independent_of_microphone_gain(rig):
    device, fake = rig
    assert device.get_audio()["playback_volume"] == 100
    device.set_playback_volume(35)
    assert device.get_audio()["playback_volume"] == 35
    assert fake.headset.microphone_level == 100
    with pytest.raises(DeviceError, match="between 0 and 100"):
        device.set_playback_volume(-1)
    assert fake.headset.playback.level == 35
    assert device.get_audio()["microphone_volume"] == 100


def test_microphone_test_capability_and_device_calls(rig):
    device, _ = rig
    assert device.capabilities()["audio"]["microphone_test"]["max_seconds"] == 10
    assert device.get_audio()["microphone_test"]["state"] == "idle"
    device.set_microphone_test("record")
    with device.microphone_test._lock:
        thread = device.microphone_test._thread
    if thread is not None:
        thread.join(timeout=2)
    state = device.get_microphone_test()
    assert state["state"] == "ready"
    assert state["duration_ms"] == 1000
    device.set_microphone_test("play")
    with device.microphone_test._lock:
        thread = device.microphone_test._thread
    if thread is not None:
        thread.join(timeout=2)
    assert device.get_microphone_test()["state"] == "ready"
    device.set_microphone_test("clear")
    assert device.get_microphone_test()["state"] == "idle"
    with pytest.raises(DeviceError):
        device.set_microphone_test("anything_else")


def test_capture_endpoint_matches_physical_usb_ancestor(monkeypatch):
    from openrazer_win.hid import windows_audio
    from openrazer_win.hid.devices import AttachedDevice
    from openrazer_win.hid.base import HidDeviceInfo, HidError
    hid_id = r"HID\VID_1532&PID_0528&MI_03&COL03\first"
    first = r"SWD\MMDEVAPI\{0.0.1.00000000}.{first}"
    second = r"SWD\MMDEVAPI\{0.0.1.00000000}.{second}"
    render = r"SWD\MMDEVAPI\{0.0.0.00000000}.{speaker}"
    other_render = r"SWD\MMDEVAPI\{0.0.0.00000000}.{other}"
    root = r"USB\VID_1532&PID_0528\FIRST"
    ancestors = {hid_id.lower(): root, first.lower(): root, second.lower(): root + '2', render.lower(): root, other_render.lower(): root + '2'}
    monkeypatch.setattr(windows_audio, '_usb_ancestor', lambda node, prefix: ancestors.get(node.lower(), ''))
    nodes = [AttachedDevice(node, 'Same friendly name', 'AudioEndpoint', None, None)
             for node in (first, second, render, other_render)]
    monkeypatch.setattr(windows_audio, 'list_attached', lambda: nodes)
    control = HidDeviceInfo(r"\\?\hid#vid_1532&pid_0528&mi_03&col03#first#{guid}", 0x1532, 0x0528)
    microphone = windows_audio.WindowsCaptureVolume(control)
    assert microphone._endpoint_id() == r"{0.0.1.00000000}.{first}"
    playback = windows_audio.WindowsPlaybackVolume(control)
    assert playback._endpoint_id() == r"{0.0.0.00000000}.{speaker}"
    assert not playback.require_hardware_volume
    ancestors[other_render.lower()] = root
    with pytest.raises(HidError, match="one playback endpoint"):
        playback._endpoint_id()
    ancestors[second.lower()] = root
    with pytest.raises(HidError, match="one microphone endpoint"):
        microphone._endpoint_id()


def test_sleep_timer_requires_readback(rig):
    device, fake = rig
    fake.headset.ignore_idle_writes = 1
    device.set_idle_time(3600)
    assert device.get_idle_time() == 3600
    fake.headset.ignore_idle_writes = 2
    with pytest.raises(DeviceError, match="did not confirm"):
        device.set_idle_time(900)
    assert device.get_idle_time() == 3600
