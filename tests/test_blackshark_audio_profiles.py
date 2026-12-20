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


def test_rename_keeps_active_status_settings_order_and_timestamp(rig):
    service, device = rig
    service.rpc_profile_create(SERIAL, "Music")
    eq(service, "playback", "music")
    service.rpc_profile_create(SERIAL, "Gaming")
    effect(service, "microphone", "voice_gate", 75)
    audio = device.audio_profile_snapshot()
    saved = service.profiles.get(SERIAL, "Gaming")
    result = service.rpc_profile_rename(SERIAL, "gaming", "  Spiele   🎧  ")
    assert result == {"old_name": "Gaming", "name": "Spiele 🎧"}
    assert service.profiles.names(SERIAL) == ["Music", "Spiele 🎧"]
    assert service.profiles.get(SERIAL, "Spiele 🎧") == dict(saved, name="Spiele 🎧")
    assert service.profiles.active(SERIAL) == "Spiele 🎧"
    assert device.audio_profile_snapshot() == audio
    with pytest.raises(RpcError, match="already a profile"):
        service.rpc_profile_rename(SERIAL, "Spiele 🎧", "MUSIC")
    service.rpc_profile_rename(SERIAL, "Music", "MUSIC")
    service.rpc_profile_rename(SERIAL, "Spiele 🎧", "spiele 🎧")
    reloaded = ProfileStore(service.profiles.path)
    assert reloaded.names(SERIAL) == ["MUSIC", "spiele 🎧"]
    assert reloaded.active(SERIAL) == "spiele 🎧"
    change(service, "set_microphone_volume", 27)
    assert service.profiles.get(SERIAL, "spiele 🎧")["audio"]["microphone_volume"] == 27


def test_export_import_round_trip_without_applying(rig, monkeypatch):
    service, device = rig
    service.rpc_profile_create(SERIAL, "Music")
    eq(service, "playback", "music")
    eq(service, "microphone", "broadcast")
    effect(service, "playback", "bass_boost", 73)
    effect(service, "microphone", "noise_suppression", 60)
    change(service, "set_sidetone_level", 68)
    change(service, "set_playback_volume", 25)
    music = device.audio_profile_snapshot()
    service.rpc_profile_create(SERIAL, "Gaming")
    current = device.audio_profile_snapshot()
    with monkeypatch.context() as patch:
        # File operations must work even when the receiver cannot answer.
        def unavailable():
            raise AssertionError("file operation should not use the headset")
        patch.setattr(device, "_status", unavailable)
        document = service.rpc_profile_export(SERIAL, "Music")
        assert document == {"format": "openrazer-audio-profile", "version": 1,
                            "device": "blackshark-2020", "name": "Music", "audio": music}
        assert service.rpc_profile_import(SERIAL, document)["name"] == "Music (2)"
        assert service.rpc_profile_import(SERIAL, document)["name"] == "Music (3)"
        assert service.rpc_profile_export(SERIAL, "Music (2)") == dict(document, name="Music (2)")
    assert device.audio_profile_snapshot() == current
    assert service.profiles.active(SERIAL) == "Gaming"
    reloaded = ProfileStore(service.profiles.path)
    assert reloaded.get(SERIAL, "Music (2)")["audio"] == music
    assert reloaded.active(SERIAL) == "Gaming"
    service.rpc_profile_load(SERIAL, "Music (2)")
    assert device.audio_profile_snapshot() == music


@pytest.mark.parametrize("mutate", [
    lambda doc: doc.update(format="other"),
    lambda doc: doc.update(version=True),
    lambda doc: doc.update(version=2),
    lambda doc: doc.update(device="blackshark-2023"),
    lambda doc: doc.update(name=[]),
    lambda doc: doc.update(name="x" * 33),
    lambda doc: doc.update(active=True),
    lambda doc: doc["audio"].pop("sidetone"),
    lambda doc: doc["audio"].update(playback_volume=101),
    lambda doc: doc["audio"].update(microphone_volume=True),
    lambda doc: doc["audio"].update(sidetone={"enabled": True, "level": 0}),
    lambda doc: doc["audio"].update(recording="unexpected"),
    lambda doc: doc["audio"]["equalizers"].update(other={}),
    lambda doc: doc["audio"]["equalizers"]["playback"].update(bands=[13] * 10),
    lambda doc: doc["audio"]["equalizers"]["playback"].update(endpoint="unexpected"),
    lambda doc: doc["audio"]["equalizers"]["microphone"]["enhancements"].update(other={"enabled": True, "strength": 50}),
    lambda doc: doc["audio"]["equalizers"]["microphone"]["enhancements"]["voice_gate"].update(strength=101),
])
def test_bad_import_changes_nothing(rig, mutate):
    service, device = rig
    service.rpc_profile_create(SERIAL, "Current")
    document = service.rpc_profile_export(SERIAL, "Current")
    mutate(document)
    previous = service.profiles.as_dict()
    audio = device.audio_profile_snapshot()
    with pytest.raises(RpcError):
        service.rpc_profile_import(SERIAL, document)
    assert service.profiles.as_dict() == previous
    assert device.audio_profile_snapshot() == audio


def test_import_name_length_limit_and_capacity(rig):
    service, _ = rig
    name = "é" * 32
    service.rpc_profile_create(SERIAL, name)
    document = service.rpc_profile_export(SERIAL, name)
    for index in range(2, 11):
        candidate = service.rpc_profile_import(SERIAL, document)["name"]
        assert len(candidate) == 32 and candidate.endswith(f" ({index})")
    before = service.profiles.as_dict()
    with pytest.raises(RpcError, match="already has 10"):
        service.rpc_profile_import(SERIAL, document)
    assert service.profiles.as_dict() == before
    assert service.profiles.active(SERIAL) == name


def test_failed_file_save_rolls_back_import_and_rename(rig, monkeypatch):
    service, _ = rig
    service.rpc_profile_create(SERIAL, "Current")
    doc = service.rpc_profile_export(SERIAL, "Current")
    before = service.profiles.as_dict()
    # Simulate the atomic filesystem replacement failing, not a successful save.
    def fail_write(*args):
        raise OSError("read-only directory")
    monkeypatch.setattr("openrazer_win.core.profiles.os.replace", fail_write)
    with pytest.raises(RpcError, match="could not save the renamed profile"):
        service.rpc_profile_rename(SERIAL, "Current", "Other")
    with pytest.raises(RpcError, match="could not save the imported profile"):
        service.rpc_profile_import(SERIAL, doc)
    assert service.profiles.as_dict() == before
    assert ProfileStore(service.profiles.path).as_dict() == before


def test_audio_file_operations_through_rpc(rig):
    import threading

    from openrazer_win.client.rpc import RpcClient
    from openrazer_win.daemon.server import DaemonServer

    service, _ = rig
    server = DaemonServer(service, port=0)
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    thread.start()
    client = RpcClient(server.endpoint, timeout=5)
    try:
        client.call("profile.create", serial=SERIAL, name="Music")
        doc = client.call("profile.export", serial=SERIAL, name="Music")
        assert client.call("profile.import", serial=SERIAL, document=doc)["name"] == "Music (2)"
        assert client.call("profile.rename", serial=SERIAL, name="Music", new_name="Games")["name"] == "Games"
        assert [p["name"] for p in client.call("profile.list", serial=SERIAL)] == ["Games", "Music (2)"]
    finally:
        client.close()
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


def test_foreground_eq_lease_is_independent_of_audio_profiles(rig, monkeypatch):
    from openrazer_win.core import blackshark_2020

    service, device = rig
    service.rpc_profile_create(SERIAL, "Music")
    eq(service, "playback", "music")
    eq(service, "microphone", "broadcast")
    effect(service, "playback", "bass_boost", 60)
    change(service, "set_microphone_volume", 61)
    change(service, "set_playback_volume", 37)
    change(service, "set_sidetone_level", 63)
    before = device.audio_profile_snapshot()
    saved = service.profiles.as_dict()
    now = [100.0]
    monkeypatch.setattr(blackshark_2020, "time", type("Clock", (), {"monotonic": lambda: now[0]}))
    game = {"enabled": True, "preset": "game", "bands": list(PRESETS["playback"]["game"])}
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [game]) is True
    assert device.audio_profile_snapshot() == before
    assert service.profiles.as_dict() == saved
    assert service.rpc_profile_export(SERIAL, "Music")["audio"] == before
    assert device.get_audio()["host_equalizer"]["playback"]["playback_override"] == game
    # Repeat requests keep the lease without doing another file write.
    writes = []
    original = device.host_equalizer.apply_playback_override
    def track(settings):
        writes.append(settings)
        original(settings)
    monkeypatch.setattr(device.host_equalizer, "apply_playback_override", track)
    now[0] += 4
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [game]) is False
    assert writes == []
    device.expire_playback_eq()
    assert device.host_equalizer.playback_override == game
    now[0] += blackshark_2020.PLAYBACK_EQ_LEASE_SECONDS + 1
    device.expire_playback_eq()
    assert device.host_equalizer.playback_override is None
    assert device.audio_profile_snapshot() == before
    assert service.profiles.as_dict() == saved


def test_profile_changes_under_an_override_preserve_the_override(rig):
    service, device = rig
    service.rpc_profile_create(SERIAL, "Music")
    eq(service, "playback", "music")
    service.rpc_profile_create(SERIAL, "Second")
    eq(service, "playback", "movie")
    game = {"enabled": True, "preset": "game", "bands": list(PRESETS["playback"]["game"])}
    service.rpc_call(SERIAL, "set_playback_eq_override", [game])
    service.rpc_profile_load(SERIAL, "Music")
    assert device.host_equalizer.playback_override == game
    assert device.audio_profile_snapshot()["equalizers"]["playback"]["preset"] == "music"
    eq(service, "playback", "movie")
    assert device.host_equalizer.playback_override == game
    assert service.profiles.get(SERIAL, "Music")["audio"]["equalizers"]["playback"]["preset"] == "movie"
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [None]) is True
    assert device.host_equalizer.playback_override is None
    assert device.audio_profile_snapshot()["equalizers"]["playback"]["preset"] == "movie"


def test_override_replaced_and_cleared_on_restore_and_invalid_presets_refused(rig):
    service, device = rig
    game = {"enabled": True, "preset": "game", "bands": list(PRESETS["playback"]["game"])}
    music = {"enabled": True, "preset": "music", "bands": list(PRESETS["playback"]["music"])}
    service.rpc_call(SERIAL, "set_playback_eq_override", [game])
    with pytest.raises(RpcError):
        service.rpc_call(SERIAL, "set_playback_eq_override", [{"enabled": True, "preset": "game", "bands": [99] * 10}])
    assert device.host_equalizer.playback_override == game
    service.rpc_call(SERIAL, "set_playback_eq_override", [music])
    assert device.host_equalizer.playback_override == music
    device.restore()
    assert device.host_equalizer.playback_override is None
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [music]) is True
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [None]) is True
    assert service.rpc_call(SERIAL, "set_playback_eq_override", [None]) is False
