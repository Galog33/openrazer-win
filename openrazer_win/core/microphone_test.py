"""Short-lived, user-initiated microphone recordings and headset playback.

Samples never leave the daemon's memory. Status calls return only duration,
progress and level. A visible test panel renews the short operation lease.
"""
from __future__ import annotations

import array
import sys
import threading
import time

from ..hid.base import HidError

SAMPLE_RATE = 48_000
SAMPLE_BYTES = 2
MAX_SECONDS = 10
MAX_FRAMES = SAMPLE_RATE * MAX_SECONDS
MAX_BYTES = MAX_FRAMES * SAMPLE_BYTES
LEASE_SECONDS = 3.0
RETAIN_SECONDS = 120.0


def _samples(pcm: bytes):
    samples = array.array('h')
    samples.frombytes(pcm)
    if sys.byteorder != 'little':
        samples.byteswap()
    return samples


def stereo_test_samples(pcm: bytes) -> bytes:
    """Duplicate mono PCM to both ears at a fixed -6 dB test level."""
    stereo = array.array('h')
    for sample in _samples(pcm):
        level = int(sample / 2)
        stereo.extend((level, level))
    if sys.byteorder != 'little':
        stereo.byteswap()
    return stereo.tobytes()


class MicrophoneTest:
    def __init__(self, transport, clock=time.monotonic):
        self.transport = transport
        self.clock = clock
        self._lock = threading.Lock()
        self._thread = None
        self._stop = threading.Event()
        self._discard = False
        self._closed = False
        self._lease_until = 0.0
        self._expiry = None
        self._expiry_token = None
        self._clip = b''
        self._state = 'idle'
        self._frames = 0
        self._peak = 0
        self._max_peak = 0
        self._error = None

    def _cancel_expiry(self):
        if self._expiry is not None:
            self._expiry.cancel()
        self._expiry = None
        self._expiry_token = None

    def _expire(self, token):
        with self._lock:
            if self._expiry_token is token and self._thread is None:
                self._forget()

    def _schedule_expiry(self):
        self._cancel_expiry()
        token = object()
        self._expiry_token = token
        self._expiry = threading.Timer(RETAIN_SECONDS, self._expire, args=(token,))
        self._expiry.daemon = True
        self._expiry.start()

    def _forget(self):
        self._cancel_expiry()
        self._clip = b''
        self._state = 'idle'
        self._frames = self._peak = self._max_peak = 0
        self._error = None

    def _check_lease(self):
        if self._thread is not None and not self._stop.is_set() and self.clock() >= self._lease_until:
            # The panel was closed, hidden or disconnected. Drop the clip
            # rather than recording or replaying in an unseen session.
            self._discard = True
            self._stop.set()
            self._clip = b''

    def _should_stop(self):
        with self._lock:
            self._check_lease()
            return self._stop.is_set()

    def status(self, keep_alive=False):
        with self._lock:
            self._check_lease()
            if keep_alive and self._thread is not None and not self._stop.is_set():
                self._lease_until = self.clock() + LEASE_SECONDS
            return {
                'state': self._state,
                'stopping': self._thread is not None and self._stop.is_set(),
                'elapsed_ms': self._frames * 1000 // SAMPLE_RATE,
                'duration_ms': (len(self._clip) * 1000 + SAMPLE_RATE * SAMPLE_BYTES - 1) // (SAMPLE_RATE * SAMPLE_BYTES),
                'peak': self._peak if self._state == 'recording' else self._max_peak,
                'error': self._error,
            }

    def _begin(self, state, task, args=()):
        if self._closed:
            raise HidError('The microphone test is closed')
        if self._thread is not None:
            raise HidError('Stop the active microphone test first')
        self._cancel_expiry()
        self._state = state
        self._frames = self._peak = 0
        self._error = None
        self._stop = threading.Event()
        self._discard = False
        self._lease_until = self.clock() + LEASE_SECONDS
        self._thread = threading.Thread(target=task, args=args, name='openrazer-microphone-test', daemon=True)
        try:
            self._thread.start()
        except RuntimeError as error:
            self._thread = None
            self._state = 'ready' if self._clip else 'idle'
            if self._clip:
                self._schedule_expiry()
            raise HidError(str(error)) from error

    def record(self):
        with self._lock:
            self._begin('recording', self._record)
            self._clip = b''
            self._max_peak = 0

    def play(self):
        with self._lock:
            if not self._clip:
                raise HidError('Record a microphone test first')
            self._begin('playing', self._play, (self._clip,))

    def stop(self):
        with self._lock:
            if self._thread is not None:
                self._stop.set()

    def clear(self):
        with self._lock:
            self._forget()
            if self._thread is not None:
                self._discard = True
                self._stop.set()
                self._state = 'clearing'

    def close(self):
        with self._lock:
            self._closed = True
            self._discard = True
            self._stop.set()
            self._forget()
            thread = self._thread
        if thread is not None:
            thread.join(timeout=2.0)

    def _record(self):
        recording = bytearray()
        error = None

        def append(packet):
            if self._should_stop():
                return
            if len(packet) % SAMPLE_BYTES:
                raise HidError('Windows returned an incomplete microphone sample')
            packet = packet[:MAX_BYTES - len(recording)]
            recording.extend(packet)
            peak = max((abs(sample) for sample in _samples(packet)), default=0)
            with self._lock:
                if not self._discard:
                    self._frames = len(recording) // SAMPLE_BYTES
                    self._peak = min(100, round(peak * 100 / 32768))
                    self._max_peak = max(self._max_peak, self._peak)
                if len(recording) >= MAX_BYTES:
                    self._stop.set()

        try:
            self.transport.capture(self._should_stop, append, MAX_FRAMES)
            if not recording and not self._should_stop():
                raise HidError('No microphone samples were received')
        except Exception as failure:
            error = str(failure)
        finally:
            with self._lock:
                self._check_lease()
                self._thread = None
                if self._discard or self._closed:
                    self._forget()
                else:
                    self._clip = bytes(recording) if error is None else b''
                    self._error = error
                    self._state = 'ready' if self._clip else 'idle'
                    if self._clip:
                        self._schedule_expiry()

    def _play(self, recording):
        error = None

        def progress(frames):
            with self._lock:
                if not self._discard:
                    self._frames = min(frames, len(recording) // SAMPLE_BYTES)

        try:
            if not self._should_stop():
                self.transport.playback(self._should_stop, stereo_test_samples(recording), progress)
        except Exception as failure:
            error = str(failure)
        finally:
            with self._lock:
                self._check_lease()
                self._thread = None
                if self._discard or self._closed:
                    self._forget()
                else:
                    self._error = error
                    self._state = 'ready'
                    self._schedule_expiry()
