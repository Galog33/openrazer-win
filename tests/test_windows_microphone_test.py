"""Drive the documented WASAPI buffer interfaces without opening real audio."""
import ctypes
from contextlib import contextmanager

import pytest

from openrazer_win.hid import windows_microphone_test as wasapi
from openrazer_win.hid.base import HidError


class Endpoint:
    def __init__(self, identity):
        self.identity = identity

    def endpoint_id(self):
        return self.identity


@pytest.fixture
def transport(monkeypatch):
    transport = wasapi.WindowsMicrophoneTestAudio(Endpoint('specific capture'), Endpoint('specific render'))
    calls = []

    @contextmanager
    def stream(endpoint, channels, render):
        calls.append(('stream', endpoint, channels, render))
        yield 'client', 'render' if render else 'capture', 4

    monkeypatch.setattr(wasapi, '_stream', stream)
    monkeypatch.setattr(wasapi.time, 'sleep', lambda _: None)
    return transport, calls


def test_capture_releases_entire_packet_and_handles_silence(transport, monkeypatch):
    device, calls = transport
    first = ctypes.create_string_buffer(b'\x11\x22' * 3)
    packets = [(3, first, 0), (4, None, wasapi._SILENT)]
    received = []

    def call(interface, index, result, types, *args):
        calls.append((interface, index))
        if interface == 'capture' and index == 5:
            args[0]._obj.value = packets[0][0]
        elif interface == 'capture' and index == 3:
            frames, data, flags = packets[0]
            args[0]._obj.value = ctypes.addressof(data) if data is not None else None
            args[1]._obj.value = frames
            args[2]._obj.value = flags
        elif interface == 'capture' and index == 4:
            frames, _, _ = packets.pop(0)
            assert args[0] == frames
        return 0

    monkeypatch.setattr(wasapi, '_call', call)
    device.capture(lambda: False, received.append, 6)
    assert received == [b'\x11\x22' * 3, bytes(6)]
    assert packets == []
    assert calls[0] == ('stream', 'specific capture', 1, False)
    assert calls[-1] == ('client', 11)


def test_capture_discontinuity_discards_partial_recording_and_stops(transport, monkeypatch):
    device, calls = transport
    packets = [0, wasapi._DISCONTINUITY | wasapi._SILENT]
    data = ctypes.create_string_buffer(b'\x00\x01' * 2)

    def call(interface, index, result, types, *args):
        calls.append((interface, index))
        if interface == 'capture' and index == 5:
            args[0]._obj.value = 2
        elif interface == 'capture' and index == 3:
            args[0]._obj.value = ctypes.addressof(data)
            args[1]._obj.value = 2
            args[2]._obj.value = packets[0]
        elif interface == 'capture' and index == 4:
            packets.pop(0)
        return 0

    monkeypatch.setattr(wasapi, '_call', call)
    with pytest.raises(HidError, match='lost audio packets'):
        device.capture(lambda: False, lambda _: None, 10)
    assert packets == []
    assert calls[-1] == ('client', 11)


def test_playback_primes_and_drains_only_the_requested_endpoint(transport, monkeypatch):
    device, calls = transport
    pcm = bytes(range(28))  # seven stereo PCM16 frames
    padding = iter([2, 1, 1, 0])
    written = bytearray()
    progress = []
    buffer = None

    def call(interface, index, result, types, *args):
        nonlocal buffer
        calls.append((interface, index))
        if interface == 'client' and index == 5:
            args[0]._obj.value = 0
        elif interface == 'client' and index == 6:
            args[0]._obj.value = next(padding)
        elif interface == 'render' and index == 3:
            buffer = ctypes.create_string_buffer(args[0] * 4)
            args[1]._obj.value = ctypes.addressof(buffer)
        elif interface == 'render' and index == 4:
            assert args[1] == 0
            written.extend(buffer.raw)
        return 0

    monkeypatch.setattr(wasapi, '_call', call)
    device.playback(lambda: False, pcm, progress.append)
    assert bytes(written) == pcm
    assert progress[-1] == 7
    assert calls[0] == ('stream', 'specific render', 2, True)
    assert calls.index(('render', 4)) < calls.index(('client', 10))
    assert calls[-1] == ('client', 11)


def test_cancel_before_start_opens_no_audio_stream(transport):
    device, calls = transport
    device.capture(lambda: True, lambda _: None, 10)
    device.playback(lambda: True, bytes(4), lambda _: None)
    assert calls == []
