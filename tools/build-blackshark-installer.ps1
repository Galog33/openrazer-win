# Build a complete offline Windows x64 installer from this checkout.
# Requires the project's Python build environment (including PyInstaller),
# the pinned Rust toolchain, and the MSVC C++ build tools.
param(
    [string]$EqualizerInstaller,
    [string]$Python
)
$ErrorActionPreference = 'Stop'

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Python) { $Python = Join-Path $repo '.venv\Scripts\python.exe' }
if (-not (Test-Path -LiteralPath $Python -PathType Leaf)) { throw 'Set -Python to a Python environment containing openrazer-win and PyInstaller.' }
$Python = (Resolve-Path -LiteralPath $Python).Path
$studio = Join-Path $repo 'studio'
$build = Join-Path $studio 'target\blackshark-build'
$payload = Join-Path $build 'payload'
$chroma = Join-Path $build 'chroma'
$dist = Join-Path $repo 'dist'
foreach ($dir in @($build, $payload, $chroma, $dist)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }

# The unmodified official installer is the version tested with the headset.
# SHA-256 also matches the independently packaged Chocolatey 1.4.2 release.
$apoName = 'EqualizerAPO-x64-1.4.2.exe'
$apoHash = '7403BE7427BBE1936A40DDED082829B6E217FC4F5990FEE5CBA501F0AE055AFA'
$apoPayload = Join-Path $payload $apoName
if ($EqualizerInstaller) {
    $EqualizerInstaller = (Resolve-Path -LiteralPath $EqualizerInstaller).Path
    if ((Get-FileHash -LiteralPath $EqualizerInstaller -Algorithm SHA256).Hash -ne $apoHash) { throw 'Equalizer APO installer SHA-256 does not match the pinned official release.' }
    if ($EqualizerInstaller -ne $apoPayload) { Copy-Item -LiteralPath $EqualizerInstaller -Destination $apoPayload -Force }
} elseif (-not (Test-Path -LiteralPath $apoPayload)) {
    $download = Join-Path $build ($apoName + '.download')
    Invoke-WebRequest -UseBasicParsing -Uri "https://sourceforge.net/projects/equalizerapo/files/1.4.2/$apoName/download" -OutFile $download
    if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $apoHash) { throw 'Downloaded Equalizer APO installer failed the pinned SHA-256 check.' }
    Move-Item -LiteralPath $download -Destination $apoPayload
}
if ((Get-FileHash -LiteralPath $apoPayload -Algorithm SHA256).Hash -ne $apoHash) { throw 'Cached Equalizer APO installer is invalid.' }

function Check-Native([string]$Step) { if ($LASTEXITCODE -ne 0) { throw "$Step failed (exit $LASTEXITCODE)." } }

$oldFlags = $env:RUSTFLAGS
$oldPayload = $env:OPENRAZER_STUDIO_PAYLOAD
$oldAudio = $env:OPENRAZER_STUDIO_AUDIO_PAYLOAD
$oldChroma = $env:OPENRAZER_STUDIO_CHROMA
Push-Location $repo
try {
    & $Python -m PyInstaller --clean --noconfirm --distpath (Join-Path $build 'daemon') --workpath (Join-Path $build 'pyinstaller') packaging/openrazer-win.spec
    Check-Native 'Build daemon'
    Copy-Item -LiteralPath (Join-Path $build 'daemon\openrazer-win.exe') -Destination $payload -Force

    Set-Location $studio
    # Avoid requiring a separate Visual C++ redistributable before the setup
    # wizard can start on a clean Windows installation.
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    cargo build --release --locked -p openrazer-chroma
    Check-Native 'Build x64 Chroma'
    cargo build --release --locked --target i686-pc-windows-msvc -p openrazer-chroma
    Check-Native 'Build x86 Chroma'
    Copy-Item -LiteralPath 'target\release\rzchromasdk.dll' -Destination (Join-Path $chroma 'RzChromaSDK64.dll') -Force
    Copy-Item -LiteralPath 'target\i686-pc-windows-msvc\release\rzchromasdk.dll' -Destination (Join-Path $chroma 'RzChromaSDK.dll') -Force
    $env:OPENRAZER_STUDIO_CHROMA = $chroma
    cargo build --release --locked -p openrazer-studio
    Check-Native 'Build Studio'
    Copy-Item -LiteralPath 'target\release\openrazer-studio.exe' -Destination $payload -Force

    rustc --edition 2021 --target x86_64-pc-windows-msvc --test -C opt-level=3 -C target-feature=+crt-static ..\audio\openrazer_dynamics.rs -o (Join-Path $build 'dynamics-tests.exe')
    Check-Native 'Build dynamics tests'
    & (Join-Path $build 'dynamics-tests.exe')
    Check-Native 'Run dynamics tests'
    rustc --edition 2021 --target x86_64-pc-windows-msvc --crate-type cdylib -C opt-level=3 -C panic=abort -C target-feature=+crt-static ..\audio\openrazer_dynamics.rs -o (Join-Path $payload 'OpenRazerDynamics2.dll')
    Check-Native 'Build OpenRazer Dynamics'

    $env:OPENRAZER_STUDIO_PAYLOAD = $payload
    $env:OPENRAZER_STUDIO_AUDIO_PAYLOAD = $payload
    cargo build --release --locked -p openrazer-studio-setup
    Check-Native 'Build complete installer'
    $setup = Join-Path $studio 'target\release\openrazer-studio-setup.exe'
    foreach ($program in @($setup, (Join-Path $payload 'openrazer-studio.exe'))) {
        $check = Start-Process -FilePath $program -ArgumentList '--self-test' -WindowStyle Hidden -Wait -PassThru
        if ($check.ExitCode -ne 0) { throw "Self-test failed: $program" }
    }
    & (Join-Path $payload 'openrazer-win.exe') --version
    Check-Native 'Daemon version check'
    # Validate exactly which payload files were embedded, then check the
    # native programs do not import a separately installed MSVC runtime.
    $verify = @'
from pathlib import Path
import ctypes as C
import sys, pefile
from PyInstaller.archive.readers import CArchiveReader
setup, payload, chroma = map(Path, sys.argv[1:])
image = setup.read_bytes()
studio = (payload / 'openrazer-studio.exe').read_bytes()
for name in ('openrazer-studio.exe', 'openrazer-win.exe', 'EqualizerAPO-x64-1.4.2.exe', 'OpenRazerDynamics2.dll'):
    assert (payload / name).read_bytes() in image, f'Missing embedded payload: {name}'
for name in ('RzChromaSDK64.dll', 'RzChromaSDK.dll'):
    assert (chroma / name).read_bytes() in studio, f'Missing embedded Chroma payload: {name}'
archive = CArchiveReader(str(payload / 'openrazer-win.exe'))
names = {name.replace('\\', '/').lower() for name in archive.toc}
assert f'python{sys.version_info.major}{sys.version_info.minor}.dll' in names, 'Missing bundled Python runtime'
assert 'vcruntime140.dll' in names, 'Missing bundled Python MSVC runtime'
for name in ('devices.json', 'keymap.json', 'keys.json', 'recipes.json'):
    assert f'openrazer_win/devices/data/{name}' in names, f'Missing generated device data: {name}'
for path in (setup, payload / 'openrazer-studio.exe', payload / 'OpenRazerDynamics2.dll', chroma / 'RzChromaSDK64.dll', chroma / 'RzChromaSDK.dll'):
    with pefile.PE(str(path)) as pe:
        imports = [entry.dll.lower() for entry in pe.DIRECTORY_ENTRY_IMPORT]
        assert not any(name.startswith((b'vcruntime', b'msvcp140')) for name in imports), f'External MSVC runtime required by {path.name}'
# Load the exact packaged VST DLL and exercise its public host ABI using a
# synthetic buffer. This needs neither the live headset nor an audio stream.
class Effect(C.Structure):
    _fields_ = [('magic', C.c_int32), ('dispatch', C.c_void_p), ('process', C.c_void_p), ('set', C.c_void_p), ('get', C.c_void_p),
                ('programs', C.c_int32), ('parameters', C.c_int32), ('inputs', C.c_int32), ('outputs', C.c_int32), ('flags', C.c_int32),
                ('reserved1', C.c_ssize_t), ('reserved2', C.c_ssize_t), ('latency', C.c_int32), ('real', C.c_int32), ('offline', C.c_int32),
                ('ratio', C.c_float), ('object', C.c_void_p), ('user', C.c_void_p), ('id', C.c_int32), ('version', C.c_int32), ('replace', C.c_void_p)]
effect_ptr = C.POINTER(Effect)
plugin = C.CDLL(str(payload / 'OpenRazerDynamics2.dll'))
plugin.VSTPluginMain.argtypes = [C.c_void_p]
plugin.VSTPluginMain.restype = effect_ptr
effect = plugin.VSTPluginMain(None)
assert effect and effect.contents.magic == int.from_bytes(b'VstP', 'big')
assert (effect.contents.parameters, effect.contents.inputs, effect.contents.outputs, effect.contents.version) == (4, 2, 2, 2000)
dispatch = C.CFUNCTYPE(C.c_ssize_t, effect_ptr, C.c_int32, C.c_int32, C.c_ssize_t, C.c_void_p, C.c_float)(effect.contents.dispatch)
set_parameter = C.CFUNCTYPE(None, effect_ptr, C.c_int32, C.c_float)(effect.contents.set)
channels = C.POINTER(C.c_float) * 2
process = C.CFUNCTYPE(None, effect_ptr, channels, channels, C.c_int32)(effect.contents.replace)
try:
    dispatch(effect, 0, 0, 0, None, 0)
    dispatch(effect, 10, 0, 0, None, 48000)
    for index in (0, 1, 3): set_parameter(effect, index, 0)
    dispatch(effect, 12, 0, 1, None, 0)
    samples = (C.c_float * 1024)(*([0.125] * 1024))
    left, right = (C.c_float * 1024)(), (C.c_float * 1024)()
    process(effect, channels(samples, samples), channels(left, right), 1024)
    assert all(value == 0.125 for value in (*left, *right)), 'Packaged DLL failed transparent processing'
    set_parameter(effect, 3, 1)
    dispatch(effect, 12, 0, 1, None, 0)
    assert effect.contents.latency == 1024, 'Packaged DLL did not enable the noise processor'
finally:
    dispatch(effect, 1, 0, 0, None, 0)
print('All embedded payloads, native runtimes, device data and VST host ABI checks passed.')
'@
    $verify | & $Python - $setup $payload $chroma
    Check-Native 'Verify packaged components'
    $output = Join-Path $dist 'OpenRazer-Studio-BlackShark-Setup-x64.exe'
    Copy-Item -LiteralPath $setup -Destination $output -Force
    $hash = (Get-FileHash -LiteralPath $output -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText(($output + '.sha256'), "$hash  $([IO.Path]::GetFileName($output))`n", [System.Text.Encoding]::ASCII)
    Write-Output "Installer: $output"
    Write-Output "SHA-256: $hash"
} finally {
    $env:RUSTFLAGS = $oldFlags
    $env:OPENRAZER_STUDIO_PAYLOAD = $oldPayload
    $env:OPENRAZER_STUDIO_AUDIO_PAYLOAD = $oldAudio
    $env:OPENRAZER_STUDIO_CHROMA = $oldChroma
    Pop-Location
}
