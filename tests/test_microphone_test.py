"""The microphone test only captures on request and keeps a bounded local clip."""
import struct
import threading

import pytest

from openrazer_win.core.microphone_test import LEASE_SECONDS, MAX_BYTES, MAX_FRAMES, MicrophoneTest, stereo_test_samples
from openrazer_win.hid.base import HidError


class ControlledAudio:
    def __init__(self):
        self.started = threading.Event()
        self.release = threading.Event()
        self.capture_calls = 0
        self.playback_calls = 0
        self.samples = struct.pack('<hhh', 32767, -32768, 1000) * 160
        self.played = b''

    def capture(self, should_stop, receive, maximum_frames):
        self.capture_calls += 1
        assert maximum_frames == MAX_FRAMES
        if not should_stop():
            receive(self.samples)
        self.started.set()
        assert self.release.wait(3)

    def playback(self, should_stop, pcm, progress):
        self.playback_calls += 1
        if not should_stop():
            self.played = pcm
            progress(len(pcm) // 4)
        self.started.set()
        assert self.release.wait(3)


@pytest.fixture
def rig():
    audio = ControlledAudio()
    now = [0.0]
    test = MicrophoneTest(audio, clock=lambda: now[0])
    try:
        yield test, audio, now
    finally:
        audio.release.set()
        test.close()


def finish(test, audio):
    with test._lock:
        thread = test._thread
    audio.release.set()
    if thread is not None:
        thread.join(timeout=3)
        assert not thread.is_alive()


def test_record_stop_play_and_discard(rig):
    test, audio, _ = rig
    # Reading status is passive and exposes neither the mic nor sample bytes.
    assert test.status()['state'] == 'idle'
    assert audio.capture_calls == audio.playback_calls == 0
    with pytest.raises(HidError, match='Record'):
        test.play()
    test.record()
    assert audio.started.wait(2)
    state = test.status(keep_alive=True)
    assert state['state'] == 'recording'
    assert state['elapsed_ms'] == 10
    assert state['peak'] == 100
    assert set(state) == {'state', 'stopping', 'elapsed_ms', 'duration_ms', 'peak', 'error'}
    with pytest.raises(HidError, match='active'):
        test.record()
    test.stop()
    assert test.status()['stopping']
    finish(test, audio)
    assert test.status()['state'] == 'ready'
    assert test.status()['duration_ms'] == 10
    audio.release.clear()
    audio.started.clear()
    test.play()
    assert audio.started.wait(2)
    assert test.status()['state'] == 'playing'
    assert audio.played == stereo_test_samples(audio.samples)
    assert len(audio.played) == 2 * len(audio.samples)
    test.stop()
    finish(test, audio)
    assert test.status()['state'] == 'ready'
    test.clear()
    assert test.status()['duration_ms'] == 0
    assert test.status()['state'] == 'idle'


def test_lease_expiry_discards_audio_even_if_status_is_read(rig):
    test, audio, now = rig
    test.record()
    assert audio.started.wait(2)
    now[0] = LEASE_SECONDS + 0.1
    # A passive device scan or even a stale foreground poll cannot revive
    # a lease that has already expired.
    assert test.status()['stopping']
    assert test.status(keep_alive=True)['stopping']
    finish(test, audio)
    assert test.status()['state'] == 'idle'
    assert test.status()['duration_ms'] == 0


def test_foreground_status_renews_lease_but_background_status_does_not(rig):
    test, audio, now = rig
    test.record()
    assert audio.started.wait(2)
    now[0] = LEASE_SECONDS - 0.2
    test.status(keep_alive=True)
    now[0] += LEASE_SECONDS - 0.1
    assert not test.status()['stopping']
    now[0] += 0.2
    assert test.status()['stopping']
    finish(test, audio)


def test_clip_expires_and_new_recording_replaces_it(rig):
    test, audio, _ = rig
    test.record()
    assert audio.started.wait(2)
    finish(test, audio)
    token = test._expiry_token
    test._expire(token)
    assert test.status()['duration_ms'] == 0
    audio.release.clear()
    audio.started.clear()
    test.record()
    assert audio.started.wait(2)
    test.clear()
    assert test.status()['state'] == 'clearing'
    finish(test, audio)
    assert test.status()['state'] == 'idle'
    assert test.status()['duration_ms'] == 0


def test_capture_limit_and_fixed_level_stereo_conversion(rig):
    test, audio, _ = rig
    audio.samples = b'\x00\x40' * (MAX_FRAMES + 100)
    test.record()
    assert audio.started.wait(2)
    finish(test, audio)
    assert test.status()['duration_ms'] == 10_000
    assert len(test._clip) == MAX_BYTES
    assert stereo_test_samples(struct.pack('<hhh', 32767, -32768, 1000)) == struct.pack(
        '<hhhhhh', 16383, 16383, -16384, -16384, 500, 500)


def test_capture_failure_reports_error_and_discards_partial_recording(rig):
    test, audio, _ = rig

    def capture(should_stop, receive, maximum_frames):
        receive(audio.samples)
        raise HidError('Test endpoint disconnected')

    audio.capture = capture
    test.record()
    finish(test, audio)
    assert test.status()['state'] == 'idle'
    assert test.status()['duration_ms'] == 0
    assert test.status()['error'] == 'Test endpoint disconnected'
