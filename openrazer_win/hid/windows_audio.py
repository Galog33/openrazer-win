"""Access the microphone and playback levels of a specific USB audio device.

Windows owns USB Audio Class volume requests. Use its endpoint API and
match the audio endpoint's PnP ancestry to the control HID's physical USB
device, so neither the default audio device nor a similarly named one is used.
"""
from __future__ import annotations

import ctypes
import sys
import uuid
from contextlib import contextmanager

from .base import HidDeviceInfo, HidError
from .devices import list_attached
from .win32 import GUID

_VOID = ctypes.c_void_p
_DWORD = ctypes.c_uint32
_HRESULT = ctypes.c_long
_ENDPOINT_HARDWARE_SUPPORT_VOLUME = 1
_CLSCTX_INPROC_SERVER = 1
_RPC_E_CHANGED_MODE = 0x80010106


def _guid(text: str) -> GUID:
    return GUID.from_buffer_copy(uuid.UUID(text).bytes_le)


def _check(result: int) -> None:
    if result < 0:
        raise HidError('Windows audio endpoint error 0x{0:08x}'.format(result & 0xffffffff))


def _call(interface, index, result_type, parameter_types, *args):
    table = ctypes.cast(interface, ctypes.POINTER(ctypes.POINTER(_VOID))).contents
    method = ctypes.WINFUNCTYPE(result_type, _VOID, *parameter_types)(table[index])
    return method(interface, *args)


@contextmanager
def activate_endpoint(endpoint_id: str, interface_id: str, apartment: int = 0):
    """Activate a specific MMDevice interface on the calling thread."""
    if sys.platform != 'win32':
        raise HidError('Windows audio is unavailable on this platform')
    ole = ctypes.WinDLL('ole32')
    ole.CoInitializeEx.argtypes = [_VOID, _DWORD]
    ole.CoInitializeEx.restype = _HRESULT
    ole.CoCreateInstance.argtypes = [ctypes.POINTER(GUID), _VOID, _DWORD,
                                       ctypes.POINTER(GUID), ctypes.POINTER(_VOID)]
    ole.CoCreateInstance.restype = _HRESULT
    ole.CoUninitialize.argtypes = []
    ole.CoUninitialize.restype = None
    initialized = ole.CoInitializeEx(None, apartment)
    if initialized & 0xffffffff != _RPC_E_CHANGED_MODE:
        _check(initialized)
    enumerator, endpoint, interface = _VOID(), _VOID(), _VOID()
    try:
        clsid = _guid('BCDE0395-E52F-467C-8E3D-C4579291692E')
        enumerator_id = _guid('A95664D2-9614-4F35-A746-DE8DB63617E6')
        iid = _guid(interface_id)
        _check(ole.CoCreateInstance(ctypes.byref(clsid), None, _CLSCTX_INPROC_SERVER,
                                   ctypes.byref(enumerator_id), ctypes.byref(enumerator)))
        # IMMDeviceEnumerator::GetDevice and IMMDevice::Activate.
        _check(_call(enumerator, 5, _HRESULT, [ctypes.c_wchar_p, ctypes.POINTER(_VOID)],
                     endpoint_id, ctypes.byref(endpoint)))
        _check(_call(endpoint, 3, _HRESULT, [ctypes.POINTER(GUID), _DWORD, _VOID, ctypes.POINTER(_VOID)],
                     ctypes.byref(iid), _CLSCTX_INPROC_SERVER, None, ctypes.byref(interface)))
        yield interface
    finally:
        for pointer in (interface, endpoint, enumerator):
            if pointer.value:
                _call(pointer, 2, _DWORD, [])  # IUnknown::Release
        if initialized >= 0:
            ole.CoUninitialize()


def _hid_instance(path: str) -> str:
    return path.removeprefix('\\\\?\\').rsplit('#{', 1)[0].replace('#', '\\')


def _usb_ancestor(instance: str, prefix: str) -> str:
    cfgmgr = ctypes.WinDLL('cfgmgr32', use_last_error=True)
    cfgmgr.CM_Locate_DevNodeW.argtypes = [ctypes.POINTER(_DWORD), ctypes.c_wchar_p, _DWORD]
    cfgmgr.CM_Locate_DevNodeW.restype = _DWORD
    cfgmgr.CM_Get_Parent.argtypes = [ctypes.POINTER(_DWORD), _DWORD, _DWORD]
    cfgmgr.CM_Get_Parent.restype = _DWORD
    cfgmgr.CM_Get_Device_IDW.argtypes = [_DWORD, ctypes.c_wchar_p, _DWORD, _DWORD]
    cfgmgr.CM_Get_Device_IDW.restype = _DWORD
    node = _DWORD()
    if cfgmgr.CM_Locate_DevNodeW(ctypes.byref(node), instance, 0):
        return ''
    for _ in range(16):
        text = ctypes.create_unicode_buffer(512)
        if cfgmgr.CM_Get_Device_IDW(node, text, len(text), 0):
            break
        if text.value.upper().startswith(prefix):
            return text.value.upper()
        parent = _DWORD()
        if cfgmgr.CM_Get_Parent(ctypes.byref(parent), node, 0):
            break
        node = parent
    return ''


class _WindowsEndpointVolume:
    """An audio endpoint of the same physical receiver as `info`."""

    direction: int
    name: str
    require_hardware_volume: bool

    def __init__(self, info: HidDeviceInfo):
        self.info = info

    def _endpoint_id(self) -> str:
        prefix = 'USB\\VID_{0:04X}&PID_{1:04X}\\'.format(self.info.vendor_id, self.info.product_id)
        root = _usb_ancestor(_hid_instance(self.info.path), prefix)
        if not root:
            raise HidError('The headset USB device is unavailable')
        endpoint_prefix = 'SWD\\MMDEVAPI\\{{0.0.{0}.'.format(self.direction)
        matches = [node.instance_id[len('SWD\\MMDEVAPI\\'):] for node in list_attached()
                   if node.instance_id.upper().startswith(endpoint_prefix)
                   and _usb_ancestor(node.instance_id, prefix) == root]
        if len(matches) != 1:
            raise HidError('Could not identify one {0} endpoint for the headset'.format(self.name))
        return matches[0]

    def endpoint_id(self) -> str:
        """Resolve the Windows audio endpoint belonging to this USB receiver."""
        return self._endpoint_id()

    @contextmanager
    def _volume(self):
        if sys.platform != 'win32':
            raise HidError('Windows audio volume is unavailable on this platform')
        with activate_endpoint(self._endpoint_id(), '5CDF2C82-841E-4546-9722-0CF74078229A') as volume:
            if self.require_hardware_volume:
                # The microphone gain is specifically a hardware control.
                support = _DWORD()
                _check(_call(volume, 19, _HRESULT, [ctypes.POINTER(_DWORD)], ctypes.byref(support)))
                if not support.value & _ENDPOINT_HARDWARE_SUPPORT_VOLUME:
                    raise HidError('The headset microphone has no hardware volume control')
            yield volume

    def get_level(self) -> int:
        with self._volume() as volume:
            scalar = ctypes.c_float()
            # IAudioEndpointVolume::GetMasterVolumeLevelScalar.
            _check(_call(volume, 9, _HRESULT, [ctypes.POINTER(ctypes.c_float)], ctypes.byref(scalar)))
            return round(scalar.value * 100)

    def set_level(self, level: int) -> None:
        if not 0 <= level <= 100:
            raise HidError('{0} level must be between 0 and 100'.format(self.name.capitalize()))
        with self._volume() as volume:
            # IAudioEndpointVolume::SetMasterVolumeLevelScalar.
            _check(_call(volume, 7, _HRESULT, [ctypes.c_float, ctypes.POINTER(GUID)], level / 100, None))


class WindowsCaptureVolume(_WindowsEndpointVolume):
    direction = 1
    name = 'microphone'
    require_hardware_volume = True


class WindowsPlaybackVolume(_WindowsEndpointVolume):
    direction = 0
    name = 'playback'
    # Synapse's output slider controls the Windows endpoint level. Windows
    # implements it in software when the receiver lacks hardware volume.
    require_hardware_volume = False
