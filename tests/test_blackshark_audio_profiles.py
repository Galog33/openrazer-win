"""Audio profiles through the daemon with an emulated BlackShark receiver."""
import pytest

from openrazer_win.core.persistence import Persistence
from openrazer_win.core.profiles import ProfileStore
from openrazer_win.daemon.protocol import RpcError
from openrazer_win.daemon.server import DaemonService
from openrazer_win.hid.base import HidError
from openrazer_win.hid.equalizer_apo import PRESETS
from openrazer_win.hid.fake import FakeHidBackend, FakeRazerDevice

SERIAL = "RZ15320528"


@pytest.fixture
def rig(tmp_path):
    fake = FakeRazerDevice(0x0528, "BlackShark V2 Pro", headset=True)
    service = DaemonService(backend=FakeHidBackend([fake]),
                            persistence=Persistence(str(tmp_path / "p.json")),
                            profiles=ProfileStore(str(tmp_path / "profiles.json")),
                            enable_effects=False, chroma_port=0, openrgb_port=0)
    service.start()
    device = service.manager.devices[0]
    device.channel.wait = 0
    try:
        yield service, device
    finally:
        service.stop()


def change(service, method, value):
    service.rpc_call(SERIAL, method, [value])


def eq(service, direction, preset):
    change(service, "set_host_equalizer", {"direction": direction, "enabled": True,
           "preset": preset, "bands": list(PRESETS[direction][preset])})


def effect(service, direction, name, strength):
    change(service, "set_host_enhancement", {"direction": direction, "name": name,
           "enabled": True, "strength": strength})


def test_create_edit_duplicate_switch_and_reload(rig):
    service, device = rig
    change(service, "set_playback_volume", 36)
    change(service, "set_microphone_volume", 71)
    change(service, "set_sidetone_level", 63)
    eq(service, "playback", "music")
    eq(service, "microphone", "broadcast")
    effect(service, "microphone", "noise_suppression", 73)
    service.rpc_profile_create(SERIAL, "Music")
    effect(service, "playback", "bass_boost", 54)
    music = device.audio_profile_snapshot()
    assert service.profiles.get(SERIAL, "Music")["audio"] == music

    service.rpc_profile_create(SERIAL, "Gaming")
    gaming = device.audio_profile_snapshot()
    assert gaming["playback_volume"] == 36
    assert gaming["microphone_volume"] == 71
    assert gaming["sidetone"] == {"enabled": False, "level": 50}
    for settings in gaming["equalizers"].values():
        assert settings["bands"] == [0] * 10
        assert not settings["enabled"]
        assert not any(effect["enabled"] for effect in settings["enhancements"].values())
    eq(service, "playback", "game")
    change(service, "set_idle_time", 1800)
    # Windows volume can change without a Studio RPC.
    device.playback.set_level(41)
    service.rpc_profile_load(SERIAL, "Music")
    assert device.audio_profile_snapshot() == music
    assert device.get_idle_time() == 1800
    assert service.profiles.get(SERIAL, "Gaming")["audio"]["playback_volume"] == 41
    service.rpc_profile_create(SERIAL, "Music copy", source="Music")
    change(service, "set_sidetone", False)
    assert service.profiles.get(SERIAL, "Music")["audio"] == music
    saved = ProfileStore(service.profiles.path)
    assert saved.active(SERIAL) == "Music copy"
    assert saved.get(SERIAL, "Music")["audio"] == music
    for entry in saved.as_dict()[SERIAL]:
        assert set(entry["audio"]) == {"playback_volume", "microphone_volume", "sidetone", "equalizers"}
        assert not entry["device"] and not entry["zones"]
    service.rpc_profile_load(SERIAL, "Gaming")
    assert device.playback.get_level() == 41
    assert device.audio_profile_snapshot()["equalizers"]["playback"]["preset"] == "game"


def test_failed_profile_switch_restores_previous_state(rig, monkeypatch):
    service, device = rig
    service.rpc_profile_create(SERIAL, "First")
    eq(service, "playback", "music")
    eq(service, "microphone", "broadcast")
    change(service, "set_playback_volume", 37)
    service.rpc_profile_create(SERIAL, "Second")
    change(service, "set_playback_volume", 50)
    previous = device.audio_profile_snapshot()
    original = device.playback.set_level

    def fail_once(level):
        original(level)
        if level == 37:
            raise HidError("simulated failure after writing the volume")

    monkeypatch.setattr(device.playback, "set_level", fail_once)
    with pytest.raises(RpcError, match="Previous audio settings restored"):
        service.rpc_profile_load(SERIAL, "First")
    assert service.profiles.active(SERIAL) == "Second"
    assert device.audio_profile_snapshot() == previous


def test_missing_equalizer_prevents_switch_without_changing_levels(rig, monkeypatch):
    service, device = rig
    service.rpc_profile_create(SERIAL, "First")
    effect(service, "microphone", "noise_suppression", 50)
    service.rpc_profile_create(SERIAL, "Second")
    change(service, "set_sidetone_level", 75)
    previous = device.audio_profile_snapshot()
    original = device.host_equalizer.prepare_profile

    def unavailable(direction, settings):
        if direction == "microphone":
            raise HidError("missing plugin")
        return original(direction, settings)

    monkeypatch.setattr(device.host_equalizer, "prepare_profile", unavailable)
    with pytest.raises(RpcError, match="missing plugin"):
        service.rpc_profile_load(SERIAL, "First")
    assert device.audio_profile_snapshot() == previous
    assert service.profiles.active(SERIAL) == "Second"


def test_legacy_profile_gets_audio_state_on_load(rig):
    service, device = rig
    service.profiles.put(SERIAL, "Legacy", {"device": {"sidetone_2020": {"enabled": True, "level": 70}}})
    service.rpc_profile_load(SERIAL, "Legacy")
    assert device.audio_profile_snapshot()["sidetone"] == {"enabled": True, "level": 70}
    assert service.profiles.get(SERIAL, "Legacy")["audio"] == device.audio_profile_snapshot()
