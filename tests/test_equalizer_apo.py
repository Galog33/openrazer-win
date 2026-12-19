"""Verify the managed APO configuration without changing a real audio endpoint."""
import pytest

from openrazer_win.hid.base import HidError
from openrazer_win.hid.equalizer_apo import EqualizerApo, PRESETS, default_enhancements, default_settings, render_config, validate

OUTPUT = "{63a0424b-1177-41e1-9e83-31016253c125}"
MIC = "{2431e7a5-775b-4195-a34c-691d02ac745e}"


class Endpoint:
    def __init__(self, guid):
        self.guid = guid

    def endpoint_id(self):
        return "{0.0.0.00000000}." + self.guid


def setting(direction, preset):
    return {"enabled": True, "preset": preset, "bands": list(PRESETS[direction][preset])}


@pytest.fixture
def apo(tmp_path):
    main = tmp_path / "config.txt"
    original = b"\xef\xbb\xbf# user settings\r\nDevice: other speaker\r\nPreamp: -1 dB\r\n"
    main.write_bytes(original)
    adapter = EqualizerApo(Endpoint(OUTPUT), Endpoint(MIC), lambda: tmp_path, lambda *_: True,
                          lambda: False, lambda: False)
    return adapter, main, original


def test_independent_scoped_equalizers_preserve_config(apo):
    adapter, main, original = apo
    playback = setting("playback", "movie")
    microphone = setting("microphone", "conference")
    adapter.apply("playback", playback)
    adapter.apply("microphone", microphone)
    adapter.apply("playback", playback)
    config = main.read_bytes()
    assert config.startswith(b"\xef\xbb\xbf")
    assert config.endswith(original[3:])
    assert config.count(b"Include: ") == 2
    output = main.with_name("openrazer-blackshark-2020-playback.txt").read_bytes()
    mic = main.with_name("openrazer-blackshark-2020-microphone.txt").read_bytes()
    assert b"Device: " + OUTPUT.encode() in output and MIC.encode() not in output
    assert b"Device: " + MIC.encode() in mic and OUTPUT.encode() not in mic
    assert b"Preamp: -3 dB" in output and b"GraphicEQ: 31 3; 63 3" in output
    assert adapter.status("playback") == dict(playback, status="ready", dynamics_ready=False, noise_ready=False,
                                              enhancements=default_enhancements("playback"))
    assert adapter.status("microphone") == dict(microphone, status="ready", dynamics_ready=False, noise_ready=False,
                                                enhancements=default_enhancements("microphone"))
    adapter.apply("playback", dict(playback, enabled=False))
    assert b"GraphicEQ:" not in main.with_name("openrazer-blackshark-2020-playback.txt").read_bytes()
    assert adapter.status("microphone") == dict(microphone, status="ready", dynamics_ready=False, noise_ready=False,
                                                enhancements=default_enhancements("microphone"))
    assert main.read_bytes() == config


def test_missing_or_unattached_apo_does_not_write(apo):
    adapter, main, original = apo
    adapter.attached = lambda *_: False
    assert adapter.status("playback")["status"] == "attach"
    with pytest.raises(HidError):
        adapter.apply("playback", setting("playback", "music"))
    assert list(main.parent.iterdir()) == [main]
    assert main.read_bytes() == original
    main.unlink()
    assert adapter.status("microphone")["status"] == "missing"


@pytest.mark.parametrize("changes", [
    {"direction": "../other"}, {"enabled": 1}, {"preset": "conference"},
    {"bands": [0] * 9}, {"bands": [13] * 10}, {"bands": [True] * 10},
    {"bands": [float("nan")] * 10}, {"bands": [1] * 10},
])
def test_invalid_requests(changes):
    value = dict(default_settings(), **changes)
    direction = value.pop("direction", "playback")
    with pytest.raises(HidError):
        validate(direction, value)


def test_positive_boost_headroom_and_exact_frequency_list():
    settings = validate("playback", {"enabled": True, "preset": "custom", "bands": [-12, 12] + [0] * 8})
    result = render_config(OUTPUT, settings)
    assert b"Preamp: -12 dB" in result
    assert b"GraphicEQ: 31 -12; 63 12; 125 0; 250 0; 500 0; 1000 0; 2000 0; 4000 0; 8000 0; 16000 0\n" in result


def test_unmanaged_filename_and_displaced_include_are_rejected(apo):
    adapter, main, original = apo
    managed = main.with_name("openrazer-blackshark-2020-playback.txt")
    managed.write_bytes(b"existing user file")
    with pytest.raises(HidError):
        adapter.apply("playback", setting("playback", "movie"))
    assert managed.read_bytes() == b"existing user file"
    managed.unlink()
    main.write_bytes(original + b"Include: openrazer-blackshark-2020-playback.txt\n")
    with pytest.raises(HidError):
        adapter.apply("playback", setting("playback", "movie"))
    assert not managed.exists()


def test_static_enhancements_preserve_previous_eq_and_each_other(apo):
    adapter, main, _ = apo
    playback = setting("playback", "movie")
    adapter.apply("playback", playback)
    adapter.apply_enhancement("playback", "bass_boost", {"enabled": True, "strength": 100})
    adapter.apply_enhancement("playback", "voice_clarity", {"enabled": True, "strength": 50})
    managed = main.with_name("openrazer-blackshark-2020-playback.txt")
    content = managed.read_bytes()
    assert b"Preamp: -14.5 dB" in content
    assert b"GraphicEQ: 31 3; 63 3" in content
    assert b"Filter: ON LS Fc 100 Hz Gain 9 dB" in content
    assert b"Filter: ON PK Fc 2600 Hz Gain 2.5 dB Q 0.9" in content
    assert adapter.status("playback")["bands"] == playback["bands"]
    assert adapter.status("playback")["enhancements"]["bass_boost"]["strength"] == 100
    adapter.apply("playback", dict(playback, enabled=False))
    assert b"GraphicEQ:" not in managed.read_bytes()
    assert b"Filter: ON LS Fc 100 Hz Gain 9 dB" in managed.read_bytes()
    adapter.apply_enhancement("playback", "bass_boost", {"enabled": False, "strength": 100})
    assert b"Filter: ON LS" not in managed.read_bytes()
    assert adapter.status("playback")["enhancements"]["voice_clarity"]["enabled"]
    assert adapter.status("microphone")["enhancements"] == default_enhancements("microphone")


def test_dynamics_require_component_and_preserve_static_effects(apo):
    adapter, main, _ = apo
    with pytest.raises(HidError, match="dynamics component"):
        adapter.apply_enhancement("microphone", "normalization", {"enabled": True, "strength": 80})
    adapter.dynamics_installed = lambda: True
    adapter.apply_enhancement("microphone", "voice_clarity", {"enabled": True, "strength": 100})
    adapter.apply_enhancement("microphone", "voice_gate", {"enabled": True, "strength": 65})
    adapter.apply_enhancement("microphone", "normalization", {"enabled": True, "strength": 80})
    managed = main.with_name("openrazer-blackshark-2020-microphone.txt")
    content = managed.read_bytes()
    assert b"Filter: ON LS Fc 150 Hz Gain -8 dB" in content
    assert b'VSTPlugin: Library "OpenRazerDynamics.dll" Level 0.80 Gate 1 Thresh 0.65' in content
    adapter.dynamics_installed = lambda: False
    adapter.apply_enhancement("microphone", "normalization", {"enabled": False, "strength": 80})
    assert b"Level 0.00 Gate 1" in managed.read_bytes()
    adapter.apply_enhancement("microphone", "voice_gate", {"enabled": False, "strength": 65})
    assert b"VSTPlugin:" not in managed.read_bytes()
    assert b"Filter: ON LS Fc 150 Hz Gain -8 dB" in managed.read_bytes()


@pytest.mark.parametrize("direction,name,setting", [
    ("microphone", "bass_boost", {"enabled": True, "strength": 50}),
    ("playback", "voice_gate", {"enabled": True, "strength": 50}),
    ("playback", "noise_suppression", {"enabled": True, "strength": 50}),
    ("playback", "voice_clarity", {"enabled": True, "strength": -1}),
    ("playback", "normalization", {"enabled": True, "strength": 101}),
    ("playback", "bass_boost", {"enabled": 1, "strength": 50}),
    ("playback", "bass_boost", {"enabled": True, "strength": True}),
])
def test_invalid_enhancement_requests(apo, direction, name, setting):
    adapter, main, original = apo
    with pytest.raises(HidError):
        adapter.apply_enhancement(direction, name, setting)
    assert main.read_bytes() == original


def test_noise_suppression_uses_v2_and_migrates_legacy_settings(apo):
    adapter, main, _ = apo
    adapter.dynamics_installed = lambda: True
    legacy = dict(setting("microphone", "conference"), enhancements=default_enhancements("microphone"))
    legacy["enhancements"].pop("noise_suppression")
    legacy["enhancements"]["normalization"] = {"enabled": True, "strength": 80}
    legacy["enhancements"]["voice_gate"] = {"enabled": True, "strength": 55}
    managed = main.with_name("openrazer-blackshark-2020-microphone.txt")
    managed.write_bytes(render_config(MIC, legacy, "microphone"))
    main.write_bytes(b"\xef\xbb\xbfInclude: openrazer-blackshark-2020-microphone.txt\n" + main.read_bytes()[3:])
    # Existing users can read their old curves before installing the new plugin.
    before = managed.read_bytes()
    assert adapter.status("microphone")["enhancements"]["noise_suppression"] == {"enabled": False, "strength": 50}
    assert adapter.status("microphone")["enhancements"]["normalization"]["strength"] == 80
    with pytest.raises(HidError, match="noise suppression component"):
        adapter.apply_enhancement("microphone", "noise_suppression", {"enabled": True, "strength": 70})
    assert managed.read_bytes() == before
    adapter.dynamics_v2_installed = lambda: True
    adapter.apply_enhancement("microphone", "noise_suppression", {"enabled": True, "strength": 70})
    content = managed.read_bytes()
    assert b'VSTPlugin: Library "OpenRazerDynamics2.dll" Level 0.80 Gate 1 Thresh 0.55 Noise 0.70' in content
    assert b"GraphicEQ: 31 -8; 63 -5" in content
    assert adapter.status("microphone")["noise_ready"] is True
    assert adapter.status("microphone")["enhancements"]["normalization"]["strength"] == 80
    assert not adapter.status("playback")["enabled"]
    adapter.apply_enhancement("microphone", "noise_suppression", {"enabled": False, "strength": 70})
    assert b"Level 0.80 Gate 1 Thresh 0.55 Noise 0.00" in managed.read_bytes()
    assert adapter.status("microphone")["enhancements"]["voice_gate"]["enabled"]


def test_v2_only_install_supports_all_dynamics(apo):
    adapter, main, _ = apo
    adapter.dynamics_v2_installed = lambda: True
    adapter.apply_enhancement("playback", "normalization", {"enabled": True, "strength": 45})
    managed = main.with_name("openrazer-blackshark-2020-playback.txt")
    assert b'VSTPlugin: Library "OpenRazerDynamics2.dll" Level 0.45 Gate 0 Thresh 0.50 Noise 0.00' in managed.read_bytes()
    assert adapter.status("playback")["dynamics_ready"] is True


def test_complete_profile_round_trip_preserves_other_endpoint(apo):
    adapter, main, original = apo
    adapter.apply("microphone", setting("microphone", "conference"))
    mic = adapter.profile_state("microphone")
    adapter.apply("playback", setting("playback", "music"))
    adapter.apply_enhancement("playback", "bass_boost", {"enabled": True, "strength": 72})
    music = adapter.profile_state("playback")
    adapter.apply_profile("playback", default_settings())
    assert adapter.profile_state("playback")["bands"] == [0] * 10
    assert not adapter.profile_state("playback")["enhancements"]["bass_boost"]["enabled"]
    adapter.apply_profile("playback", music)
    assert adapter.profile_state("playback") == music
    assert adapter.profile_state("microphone") == mic
    assert main.read_bytes().endswith(original[3:])
    assert main.read_bytes().count(b"Include: ") == 2


def test_profile_preflight_refuses_missing_noise_plugin(apo):
    adapter, main, original = apo
    requested = dict(default_settings(), enhancements={"noise_suppression": {"enabled": True, "strength": 60}})
    with pytest.raises(HidError, match="requires the OpenRazer noise suppression component"):
        adapter.prepare_profile("microphone", requested)
    assert main.read_bytes() == original
    assert list(main.parent.iterdir()) == [main]


def test_playback_override_preserves_base_curve_effects_and_microphone(apo):
    adapter, main, original = apo
    adapter.apply("playback", setting("playback", "music"))
    adapter.apply("microphone", setting("microphone", "broadcast"))
    adapter.apply_enhancement("playback", "bass_boost", {"enabled": True, "strength": 50})
    output = main.with_name("openrazer-blackshark-2020-playback.txt")
    microphone = main.with_name("openrazer-blackshark-2020-microphone.txt")
    base = adapter.profile_state("playback")
    before = output.read_bytes()
    mic = microphone.read_bytes()
    game = setting("playback", "game")
    adapter.apply_playback_override(game)
    assert adapter.profile_state("playback") == base
    assert adapter.status("playback")["playback_override"] == game
    content = output.read_bytes()
    assert content.count(b"GraphicEQ:") == 1
    assert b"GraphicEQ: 31 -2; 63 -1" in content
    # The effective +2dB EQ plus the existing 4.5dB bass shelf.
    assert b"Preamp: -6.5 dB" in content
    assert b"Filter: ON LS Fc 100 Hz Gain 4.5 dB" in content
    assert microphone.read_bytes() == mic
    assert main.read_bytes().endswith(original[3:])
    assert adapter.clear_playback_override()
    assert not adapter.clear_playback_override()
    assert output.read_bytes() == before
    assert adapter.profile_state("playback") == base


def test_override_survives_base_edit_and_profile_apply_then_restores_latest(apo):
    adapter, main, _ = apo
    adapter.apply("playback", setting("playback", "music"))
    game = setting("playback", "game")
    adapter.apply_playback_override(game)
    adapter.apply("playback", setting("playback", "movie"))
    assert adapter.profile_state("playback")["preset"] == "movie"
    assert adapter.status("playback")["playback_override"] == game
    base = dict(setting("playback", "custom"), enhancements={"voice_clarity": {"enabled": True, "strength": 70}})
    adapter.apply_profile("playback", base)
    assert adapter.status("playback")["playback_override"] == game
    assert adapter.profile_state("playback")["preset"] == "custom"
    assert adapter.profile_state("playback")["enhancements"]["voice_clarity"]["strength"] == 70
    # Cleanup must not rely on Windows still advertising the endpoint.
    adapter.attached = lambda *_: False
    assert adapter.clear_playback_override()
    adapter.attached = lambda *_: True
    assert "playback_override" not in adapter.status("playback")
    output = main.with_name("openrazer-blackshark-2020-playback.txt")
    assert b"GraphicEQ: 31 0; 63 0" in output.read_bytes()
    assert b"Gain 3.5 dB" in output.read_bytes()


def test_override_clear_refuses_modified_managed_file(apo):
    adapter, main, _ = apo
    adapter.apply_playback_override(setting("playback", "game"))
    output = main.with_name("openrazer-blackshark-2020-playback.txt")
    edited = output.read_bytes() + b"# user changed this file\n"
    output.write_bytes(edited)
    with pytest.raises(HidError, match="modified externally"):
        adapter.clear_playback_override()
    assert output.read_bytes() == edited
