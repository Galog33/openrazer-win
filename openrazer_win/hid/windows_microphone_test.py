"""Shared-mode WASAPI capture and playback on the receiver's own endpoints.

The normal Windows audio processing path is used, including installed APOs.
No loopback, default-device selection, microphone persistence or volume writes.
"""
from __future__ import annotations

import ctypes
import time
from contextlib import contextmanager

from ..core.microphone_test import SAMPLE_BYTES, SAMPLE_RATE
from .base import HidError
from .windows_audio import _DWORD, _HRESULT, _VOID, _call, _check, _guid, activate_endpoint
from .win32 import GUID

_AUDIO_CLIENT = '1CB9AD4C-DBFA-4C32-B178-C2F568A703B2'
_CAPTURE_CLIENT = 'C8ADBD64-E71E-48A0-A4DE-185C395CD317'
_RENDER_CLIENT = 'F294ACFC-3146-4483-A7BF-ADDCA7C260E2'
_AUTOCONVERTPCM = 0x80000000
_SRC_DEFAULT_QUALITY = 0x08000000
_NOPERSIST = 0x00080000
_SILENT = 0x2
_DISCONTINUITY = 0x1
_BUFFER_DURATION = 1_000_000  # 100 ms in 100 ns units
_POLL_SECONDS = 0.01


class _WaveFormat(ctypes.Structure):
    _pack_ = 1
    _fields_ = [
        ('format_tag', ctypes.c_uint16),
        ('channels', ctypes.c_uint16),
        ('samples_per_second', _DWORD),
        ('average_bytes_per_second', _DWORD),
        ('block_align', ctypes.c_uint16),
        ('bits_per_sample', ctypes.c_uint16),
        ('extra_size', ctypes.c_uint16),
    ]


@contextmanager
def _stream(endpoint_id, channels, render):
    """Initialize a normal, shared PCM stream. Start is a separate operation."""
    fmt = _WaveFormat(1, channels, SAMPLE_RATE, SAMPLE_RATE * channels * SAMPLE_BYTES,
                      channels * SAMPLE_BYTES, SAMPLE_BYTES * 8, 0)
    flags = _AUTOCONVERTPCM | _SRC_DEFAULT_QUALITY
    if render:
        flags |= _NOPERSIST
    # Keep COM, the stream and its service on the worker thread.
    with activate_endpoint(endpoint_id, _AUDIO_CLIENT, apartment=2) as client:
        _check(_call(client, 3, _HRESULT, [ctypes.c_int, _DWORD, ctypes.c_int64, ctypes.c_int64,
                                            ctypes.POINTER(_WaveFormat), ctypes.POINTER(GUID)],
                     0, flags, _BUFFER_DURATION, 0, ctypes.byref(fmt), None))
        size = _DWORD()
        _check(_call(client, 4, _HRESULT, [ctypes.POINTER(_DWORD)], ctypes.byref(size)))
        if not size.value:
            raise HidError('Windows audio returned an empty endpoint buffer')
        service = _VOID()
        iid = _guid(_RENDER_CLIENT if render else _CAPTURE_CLIENT)
        try:
            _check(_call(client, 14, _HRESULT, [ctypes.POINTER(GUID), ctypes.POINTER(_VOID)],
                         ctypes.byref(iid), ctypes.byref(service)))
            yield client, service, size.value
        finally:
            if service.value:
                _call(service, 2, _DWORD, [])


@contextmanager
def _started(client):
    _check(_call(client, 10, _HRESULT, []))
    try:
        yield
    finally:
        # Stop even on cancellation or endpoint removal. Preserve the
        # original stream error if the device has disappeared.
        _call(client, 11, _HRESULT, [])


class WindowsMicrophoneTestAudio:
    def __init__(self, microphone, playback):
        self.microphone = microphone
        self.output = playback

    def capture(self, should_stop, receive, maximum_frames):
        if should_stop():
            return
        with _stream(self.microphone.endpoint_id(), 1, False) as (client, capture, _):
            if should_stop():
                return
            frames_captured = 0
            with _started(client):
                deadline = time.monotonic() + maximum_frames / SAMPLE_RATE
                while frames_captured < maximum_frames and time.monotonic() < deadline and not should_stop():
                    packet_size = _DWORD()
                    _check(_call(capture, 5, _HRESULT, [ctypes.POINTER(_DWORD)], ctypes.byref(packet_size)))
                    if not packet_size.value:
                        time.sleep(_POLL_SECONDS)
                        continue
                    data, frames, flags = _VOID(), _DWORD(), _DWORD()
                    result = _call(capture, 3, _HRESULT, [ctypes.POINTER(_VOID), ctypes.POINTER(_DWORD),
                                                        ctypes.POINTER(_DWORD), _VOID, _VOID],
                                   ctypes.byref(data), ctypes.byref(frames), ctypes.byref(flags), None, None)
                    _check(result)
                    if not frames.value:
                        # The stream buffer can be empty during a transition.
                        if result == 0:
                            _check(_call(capture, 4, _HRESULT, [_DWORD], 0))
                        time.sleep(_POLL_SECONDS)
                        continue
                    try:
                        if flags.value & _DISCONTINUITY and frames_captured:
                            raise HidError('The microphone stream lost audio packets. Try recording again.')
                        count = min(frames.value, maximum_frames - frames_captured)
                        if flags.value & _SILENT:
                            packet = bytes(count * SAMPLE_BYTES)
                        elif data.value:
                            packet = ctypes.string_at(data, count * SAMPLE_BYTES)
                        else:
                            raise HidError('Windows returned no microphone buffer')
                    finally:
                        _check(_call(capture, 4, _HRESULT, [_DWORD], frames.value))
                    if should_stop():
                        break
                    receive(packet)
                    frames_captured += count

    @staticmethod
    def _render_packet(render, pcm, start, count):
        if not count:
            return
        data = _VOID()
        _check(_call(render, 3, _HRESULT, [_DWORD, ctypes.POINTER(_VOID)], count, ctypes.byref(data)))
        flags = _SILENT
        try:
            if not data.value:
                raise HidError('Windows returned no playback buffer')
            stride = 2 * SAMPLE_BYTES
            ctypes.memmove(data, pcm[start * stride:(start + count) * stride], count * stride)
            flags = 0
        finally:
            _check(_call(render, 4, _HRESULT, [_DWORD, _DWORD], count, flags))

    def playback(self, should_stop, pcm, progress):
        if should_stop():
            return
        total_frames = len(pcm) // (2 * SAMPLE_BYTES)
        with _stream(self.output.endpoint_id(), 2, True) as (client, render, capacity):
            if should_stop():
                return
            # Prime the shared buffer and then refill only the available space.
            submitted = min(capacity, total_frames)
            self._render_packet(render, pcm, 0, submitted)
            if should_stop():
                return
            with _started(client):
                deadline = time.monotonic() + total_frames / SAMPLE_RATE + 2.0
                latency = ctypes.c_int64()
                _check(_call(client, 5, _HRESULT, [ctypes.POINTER(ctypes.c_int64)], ctypes.byref(latency)))
                while not should_stop():
                    padding = _DWORD()
                    _check(_call(client, 6, _HRESULT, [ctypes.POINTER(_DWORD)], ctypes.byref(padding)))
                    progress(max(0, submitted - padding.value))
                    if submitted == total_frames and padding.value == 0:
                        # The shared buffer is drained, but there may still be
                        # audio in the endpoint pipeline. Let the final part
                        # play while continuing to honour cancellation.
                        drain_until = time.monotonic() + min(0.25, max(0.0, latency.value / 10_000_000))
                        while time.monotonic() < drain_until and not should_stop():
                            time.sleep(_POLL_SECONDS)
                        break
                    if time.monotonic() >= deadline:
                        raise HidError('The microphone test playback did not finish in time')
                    count = min(max(0, capacity - padding.value), total_frames - submitted)
                    if count:
                        self._render_packet(render, pcm, submitted, count)
                        submitted += count
                    time.sleep(_POLL_SECONDS)
