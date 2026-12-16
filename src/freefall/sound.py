"""The computer's sound volume on Windows, for `freefall talk`.

It belongs to Windows, not to an app, so the AI has no window to change it in.
This asks Core Audio for the device sound is played on. ctypes only, like _win32.
"""

from __future__ import annotations

import ctypes
import sys
import uuid

_ENUMERATOR = "BCDE0395-E52F-467C-8E3D-C4579291692E"  # CLSID MMDeviceEnumerator
_IENUMERATOR = "A95664D2-9614-4F35-A746-DE8DB63617E6"  # IMMDeviceEnumerator
_IVOLUME = "5CDF2C82-841E-4546-9722-0CF74078229A"  # IAudioEndpointVolume
_IN_PROCESS, _PLAYED, _MULTIMEDIA = 1, 0, 1
# Places in the methods' tables; the first three are IUnknown's.
_RELEASE, _DEFAULT_ENDPOINT, _ACTIVATE = 2, 4, 3
_SET_LEVEL, _GET_LEVEL, _SET_MUTE, _GET_MUTE = 7, 9, 14, 15


def there() -> bool:
    return sys.platform == "win32"


def change(to: int | None = None, by: int = 0, mute: bool | None = None) -> tuple[int, bool]:
    """Set the volume to `to` percent, or move it by `by`, and mute or unmute it.
    With nothing given it only looks. Returns the percent and whether it is muted.
    Raises OSError when there is nothing to play sound on."""
    ole = ctypes.OleDLL("ole32")  # raises OSError for a result that is a failure
    ours = ctypes.WinDLL("ole32").CoInitializeEx(None, 0) >= 0  # otherwise the thread has COM already
    held = []

    def guid(text):
        return (ctypes.c_char * 16).from_buffer_copy(uuid.UUID(text).bytes_le)

    def call(thing, place, *args, types=()):
        table = ctypes.cast(thing, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
        return ctypes.WINFUNCTYPE(ctypes.HRESULT, ctypes.c_void_p, *types)(table[place])(thing, *args)

    def got(*args, types):
        thing = ctypes.c_void_p()
        call(*args, ctypes.byref(thing), types=(*types, ctypes.c_void_p))
        held.append(thing)
        return thing

    try:
        devices = ctypes.c_void_p()
        ole.CoCreateInstance(guid(_ENUMERATOR), None, _IN_PROCESS, guid(_IENUMERATOR), ctypes.byref(devices))
        held.append(devices)
        device = got(devices, _DEFAULT_ENDPOINT, _PLAYED, _MULTIMEDIA, types=(ctypes.c_int, ctypes.c_int))
        volume = got(
            device, _ACTIVATE, guid(_IVOLUME), _IN_PROCESS, None,
            types=(ctypes.c_void_p, ctypes.c_uint32, ctypes.c_void_p),
        )  # fmt: skip

        def level() -> int:
            now = ctypes.c_float()
            call(volume, _GET_LEVEL, ctypes.byref(now), types=(ctypes.c_void_p,))
            return round(now.value * 100)

        if to is not None or by:
            wanted = max(0, min(100, (level() if to is None else to) + by))
            call(volume, _SET_LEVEL, wanted / 100, None, types=(ctypes.c_float, ctypes.c_void_p))
            if mute is None and wanted and (by > 0 or to is not None):
                mute = False  # as the volume keys do: louder is meant to be heard
        if mute is not None:
            call(volume, _SET_MUTE, mute, None, types=(ctypes.c_int, ctypes.c_void_p))
        quiet = ctypes.c_int()
        call(volume, _GET_MUTE, ctypes.byref(quiet), types=(ctypes.c_void_p,))
        return level(), bool(quiet.value)
    finally:
        for thing in reversed(held):
            table = ctypes.cast(thing, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
            ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(table[_RELEASE])(thing)
        if ours:
            ole.CoUninitialize()
