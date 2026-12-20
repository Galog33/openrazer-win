# BlackShark V2 Pro (2020) audio support

This checklist covers the Sound, Enhancement, Mic and Power tabs of Synapse 4 as observed on the connected receiver `1532:0528` on 2026-12-19. THX Spatial Audio and the Demo tab are outside the requested scope.

## Sound

- [x] Stereo playback via the Windows USB audio endpoint.
- [x] Output volume with live Windows endpoint readback.
- [x] Open the Windows volume mixer and sound settings from Studio.
- [x] Ten-band output equalizer (31, 63, 125, 250 and 500 Hz; 1, 2, 4, 8 and 16 kHz; ±12 dB), with Game, Movie, Music and Custom presets and reset, via Equalizer APO.
- [x] Link saved audio profiles (including output EQ) to games and programs using the existing foreground application switcher. Real-headset application switching still needs a listening test.
- [x] Save and select local audio profiles.
- [x] Rename profiles and import/export them through Studio (these actions were confirmed in the current Synapse 4 profile menu).
- [x] Independent per-game output EQ override, with built-in choices or a saved custom curve. Live foreground switching remains to be verified on the physical headset.
- [x] Local installed-game discovery and searchable library for EQ overrides and full profile links, with locally cached Steam artwork where present.

## Enhancement

- [x] Bass boost with strength control (low shelf, up to 9 dB of relative boost).
- [x] Audio normalization with strength control (RMS-based dynamic leveling).
- [x] Voice clarity with strength control (speech-presence and low-mid shaping).

## Microphone

- [x] Hardware microphone input gain (0–100), with live readback.
- [x] Sidetone enable, disable and level (0–100), with Apply. Audible on/off behavior was confirmed on the physical headset.
- [x] Voice gate with adjustable threshold (-60 to -20 dBFS).
- [x] Microphone test with user-initiated recording, level display and playback of the processed microphone signal.
- [x] Ten-band microphone equalizer (31 Hz–16 kHz, ±12 dB), with Default, Mic Boost, Broadcast, Conference and Custom presets and reset, via Equalizer APO.
- [x] Microphone volume normalization with strength control.
- [x] Microphone voice clarity with strength control.
- [x] Microphone noise suppression with strength control (adaptive spectral filtering).

The physical mute button remains operational on the headset. During hardware testing it did not produce a readable HID or Windows microphone status change. Live sidetone readback is also unverified, so Studio shows the last requested value.

A second direct review of Synapse 4 (RazerAppEngine 4.0.896) with the connected 2020 receiver verified all four relevant tabs and the profile actions menu. The Mic tab exposes microphone gain, voice gate, test, normalization, voice clarity, noise suppression, EQ and sidetone. There is no separate software microphone mute switch or physical-button status indicator for this model in that interface. Neither item is a missing Synapse 4 feature. The older Synapse 3 master guide describes microphone muting under volume control; the current model-specific interface takes precedence for parity.

A read-only Windows Core Audio check on the matching capture endpoint returned hardware support mask `0x01` (hardware volume supported, hardware mute and meter flags absent). Windows can provide its own software endpoint mute in shared mode, independently of the headset's physical mute switch. The prior physical-button test found no HID report or Windows mute-state change, so the real switch position cannot presently be inferred from that endpoint. No audio settings were changed for this review. See [Microsoft's endpoint hardware support documentation](https://learn.microsoft.com/en-us/windows/win32/api/endpointvolume/nf-endpointvolume-iaudioendpointvolume-queryhardwaresupport).

## Power

- [x] Automatically switch off after 15, 30, 45 or 60 minutes, or disable the timer. All settings were written and read back on the physical receiver.
- [x] Battery percentage, charging state and last reliable percentage during charging.
- [x] Recognise the charging USB interface and refresh the sleep timer after reconnection.
- [ ] Observe actual automatic shutdown after 15 minutes without playback or microphone use.
- [ ] Repeat the charging-interface detection test with the physical USB data cable connected.

## Windows audio processing

USB captures establish that the receiver accepts hardware sidetone and timer settings. Playback and microphone EQ changes in Synapse produced no corresponding hardware commands. The expanded scope therefore requires host-side audio processing on Windows.

The implementation uses Equalizer APO as an optional backend on the actual render and capture endpoints. Install it separately, select the two BlackShark endpoints in its Device Selector, and enable their Windows audio enhancements. On Apply, Studio writes a managed configuration for the selected endpoint GUID and adds its include at the start of the existing APO configuration. Existing filters remain in place. The curves are independently designed, and automatic attenuation compensates for positive band boosts. This implements shared-mode Windows processing without routing the audio through a different default device. Exclusive and raw-mode playback/capture require separate verification. The existing HID daemon and hardware controls remain independent of the audio processor.

On 2026-12-19, Equalizer APO 1.4.2 registered its effects on both endpoints of the physical receiver. Its Benchmark tool processed a synthetic two-tone WAV using the configuration generated by the adapter. The output curve attenuated 125 Hz by 6.00 dB and 4 kHz by 0.00 dB, the microphone curve attenuated 125 Hz by 0.00 dB and 4 kHz by 6.00 dB, and an unrelated GUID had 0.00 dB attenuation at both frequencies. The original disabled curves were restored. The benchmark verifies DSP and device selection in the APO engine. Actual audible playback and live microphone monitoring remain to be confirmed on the physical headset.

Implement and verify the two equalizers first, then the bass and voice filters, dynamics processing and microphone noise suppression. Presets should use independently designed curves and be adjustable. Verify the effects with synthetic audio signals and frequency-response/level measurements before enabling an effect on real audio. The microphone test must be initiated by the user. No new effect should change audio until the user applies it.

The Enhancements tab exposes the playback bass shelf, playback and microphone voice-clarity filters, their independent normalization strengths, microphone voice gate and adaptive microphone noise suppression. The static filters and graphic EQ share one conservative headroom calculation, preserving each other's settings. Voice clarity shapes frequencies that aid speech intelligibility; it does not separate speech from other sound sources.

### Optional dynamics component

The normalization and voice gate use the original stereo dynamics processor in `audio/openrazer_dynamics.rs`. Equalizer APO hosts its VST-compatible float-processing interface. Normalization tracks signal level and gradually adjusts gain within ±12 dB at full strength, with a sample-peak guard and silence protection. Gate thresholds correspond to processed microphone level in dBFS. The gate uses hysteresis, a hold interval and smoothed gain to reduce chatter and clicks. Noise suppression uses the original implementation in `audio/noise_suppression.rs` to estimate noise power from recent spectral minima, subtract it with a bounded gain mask, and reconstruct audio with overlapped square-root Hann windows. It uses no model or external neural-network dependency. The adaptive floor takes time to settle when background noise changes. Steady fan noise, hum and broadband noise are the intended use case; transient keyboard sounds, competing speech and very quiet speech may need less strength or remain audible. The suppressor adds one analysis window of latency (1,024 samples or 21.33 ms at 48 kHz). At zero strength it follows the original zero-delay path. When combined with normalization, a spectral speech-presence estimate prevents increasing gain in noise-dominated intervals. All effects operate on shared-mode Windows audio after the static filters. They do not model Synapse's proprietary algorithms.

Build and test the optional 64-bit DLL from the repository root using the Rust toolchain:

```powershell
rustc --edition 2021 --test -C opt-level=3 audio/openrazer_dynamics.rs -o dynamics-tests.exe
.\dynamics-tests.exe
rustc --edition 2021 --crate-type cdylib -C opt-level=3 -C panic=abort audio/openrazer_dynamics.rs -o OpenRazerDynamics2.dll
```

Copy the locally built `OpenRazerDynamics2.dll` into the installed Equalizer APO `VSTPlugins` folder, normally `C:\Program Files\EqualizerAPO\VSTPlugins`, using administrator access. The protected plugin directory gives normal users read/execute access. The second version supports all three dynamics effects. Existing installations may retain the original `OpenRazerDynamics.dll`: legacy gate/normalization settings continue to use it until an enabled dynamics effect is explicitly applied with the new component installed. Noise suppression requires version 2. A fresh installation needs only version 2. The source-only project also provides a local bundled installer build, described below. The static filters remain usable without the DLL. Once installed, the plugin is loaded by the Windows audio processing engine through Equalizer APO; it processes buffers in memory without recording, file I/O, network access or allocation in the processing callback.

## Full Windows x64 installer

The private BlackShark installer build creates `dist/OpenRazer-Studio-BlackShark-Setup-x64.exe` and its SHA-256 checksum. It contains the modified Studio, the standalone PyInstaller daemon/CLI with the generated device database, both Chroma SDK stand-in architectures, the unmodified Equalizer APO 1.4.2 x64 installer and the original OpenRazer Dynamics v2 plugin. Studio, its installer and the native plugins use the static MSVC runtime, so the wizard can open without a separately installed Visual C++ redistributable. Python, Rust and MSVC are build-time requirements only. USBPcap was used for development and is unnecessary for normal headset operation.

Run the setup EXE on Windows x64. Keep **Install Equalizer APO and OpenRazer Dynamics** enabled for the full audio feature set. Studio itself is installed for the current Windows user with the usual shortcut and autostart choices. The audio step requests administrator approval, invokes the official bundled installer only if Equalizer APO is missing, and copies and checks the embedded plugin in the protected APO `VSTPlugins` folder. Choose the default Program Files location when installing Equalizer APO. Connect the headset receiver and select both the playback and capture endpoints in its Device Selector. Make sure audio enhancements are enabled for both Windows endpoints. If APO asks to reboot, defer it until the OpenRazer wizard finishes, then reboot. If the receiver is unavailable during setup, attach its endpoints using the official Device Selector when connected. In Studio, the audio status should indicate that both directions and the dynamics plugin are ready. Actual listening is necessary to confirm the effects on the physical endpoints.

Existing APO installations are reused, and their configuration and other plugins are preserved. Studio's usual Repair operation can retry an interrupted or declined audio step. In a command-line installation, `--with-audio` explicitly requests this interactive elevated step and `--no-audio` omits it. The shared Equalizer APO installation and its plugins remain available when Studio is uninstalled.

### Rebuild the offline installer

Use the private branch containing the BlackShark and installer work. Install the Windows x64 MSVC build tools, Python and the Rust toolchain pinned in `studio/rust-toolchain.toml`. From the repository root:

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -e ".[dev,ble]" pyinstaller==6.22.3
.\tools\build-blackshark-installer.ps1
```

The script obtains the official Equalizer APO installer from its [1.4.2 release](https://sourceforge.net/projects/equalizerapo/files/1.4.2/) only when it is missing, verifies its pinned SHA-256 (also published by the [Chocolatey package](https://community.chocolatey.org/packages/equalizerapo/1.4.2)), and embeds the verified copy. Supply `-EqualizerInstaller <path>` to reuse a downloaded copy. Equalizer APO is distributed separately under its own license with source available on the release page. The build verifies the standalone executables, tests the DSP, checks the embedded files byte-for-byte, and checks that the Rust binaries do not import a separate MSVC redistributable. The generated installer is unsigned and local, and the compiled files stay outside Git. Keep this custom installer for a Windows reinstall, since the upstream project releases do not include the private BlackShark changes. Personal settings and profiles reside in `%LOCALAPPDATA%\openrazer-win` and should be backed up separately.

Validation on the development machine: the ordinary Studio workspace tests, bundled installer tests, translation checker, Clippy, Python tests, fleet simulator and generated-data checks passed. The bundled copy/repair tests install the actual embedded files to isolated scratch directories and also repair a missing daemon, damaged Studio binary and damaged Dynamics DLL. The built loader validated the Python runtime and generated data in the daemon archive, loaded the actual bundled Dynamics DLL through its VST entry point, processed a synthetic buffer and verified the noise processor's reported latency. The standalone packaged CLI successfully listed an emulated 2020 receiver through an isolated daemon. The complete wizard was captured and visually checked. A full UAC-approved installation on clean Windows remains untested because no isolated Windows VM was available. The physical receiver and existing APO endpoints were checked read-only and remained ready.

### Enhancement verification

Equalizer APO 1.4.2 Benchmark processed synthetic WAV files against random, non-connected endpoint GUIDs. Full playback bass boost increased 31 Hz relative to 1 kHz by 8.79 dB. Playback clarity increased 2.6 kHz relative to 250 Hz by 7.90 dB. Microphone clarity increased 3 kHz relative to 31 Hz by 13.94 dB. Normalization in both directions brought RMS levels of 0.0424 and 0.2828 to 0.0809 and 0.0810, reducing their level difference from 16.48 dB to 0.01 dB. At a -40 dBFS gate threshold, a 0.00212 RMS signal was suppressed while the 0.08485 RMS signal passed. An unrelated endpoint showed 0.00 dB change at every measured frequency. The installed fixed-name DLL was also independently loaded by Benchmark. Test scopes were removed afterward, with physical endpoint settings untouched. Rust DSP unit tests cover normalization at 44.1, 48 and 96 kHz, peak protection, transparent bypass, silence and gate behavior. Live listening and microphone tests remain pending.

The noise-suppression benchmark used a 48 kHz Windows text-to-speech recording mixed with synthetic fan hum, colored noise and white noise. At 50% the noise-only interval dropped by 4.09 dB; at 100% it dropped by 10.83 dB. The active-speech scale-invariant signal-to-distortion ratio improved from 10.63 dB to 13.03 dB and 14.68 dB respectively. The full-strength reference speech gain was -0.91 dB. With normalization also enabled the noise reduction remained 10.83 dB and the reference speech gain was +0.05 dB. Disabled processing and an unrelated GUID were transparent and added no delay. A separate noise-only benchmark loaded the installed fixed-name version 2 plugin and measured 12.91 dB attenuation. Unit tests cover reconstruction at sample rates from 8 to 384 kHz, increasing suppression strength, changing noise level, finite processing/reset and normalization interaction. No live microphone samples were recorded for these measurements; the temporary synthetic GUID scopes were removed afterward.

### Microphone test

Studio's Sound tab offers Record, Stop recording, Play recording, Stop playback and Clear. A recording starts only when explicitly requested and ends after at most ten seconds. The daemon captures mono 48 kHz PCM16 from the matching physical receiver's Windows capture endpoint in normal WASAPI shared mode, so the installed Windows audio processing and current microphone gain are included. Recording progress and peak level are displayed. On playback the same sample is duplicated to stereo at a fixed -6 dB test level through that receiver's playback endpoint, with no system volume change. Recording and playback are mutually exclusive.

The sample is bounded to 960,000 bytes of mono PCM in daemon memory. Test RPCs carry control requests and progress metadata only, never audio samples, and do not persist or update a profile. Clear, device removal, daemon shutdown or leaving the Studio test panel discards the temporary recording. An independently expiring three-second foreground lease cancels and discards a running operation if the panel stops polling. The finished clip expires automatically two minutes after recording or playback finishes. No files are created for recordings.

The real BlackShark endpoint accepted both 48 kHz mono capture and stereo playback formats with 4,800-frame buffers. A preflight checked that capture had zero pending frames before Start and queued eight silent render frames without starting the stream. Emulator tests cover user-initiated operations, concurrent operation rejection, cancellation, lease renewal/expiry, maximum duration, clip expiration, error cleanup and stereo conversion. Mock WASAPI tests verify packet release, silent capture packets, discontinuity handling, render priming, buffer padding/drain and cancellation before opening an endpoint. Actual user voice recording and listening are pending explicit user initiation.

## Local audio profiles

The Profiles tab and the header profile picker now support the 2020 receiver. The first profile captures applied settings, and later new profiles start with flat, disabled EQ, effects and sidetone off while keeping current playback and microphone levels. Duplicate retains the selected profile's settings. Profiles are stored per receiver in the existing local `profiles.json` store. Applied changes update the active profile. Windows endpoint volume changes are captured when leaving it. The existing Studio application links can assign a complete audio profile to a foreground executable, with an optional default profile when leaving it.

Each profile holds playback and microphone levels, the last successfully requested sidetone setting, and the available managed playback and microphone EQ and enhancement settings. It contains no endpoint GUIDs, recordings, battery readings or sleep timer. An unavailable APO direction may be omitted when saving; a profile that contains that direction requires the endpoint to be ready and any enabled effect's plugin to be installed before switching. Both directions are validated before hardware changes. Errors during the switch attempt restoration of the previous settings, and an unsuccessful restoration clears the active marker. The selected profile name persists locally; no extra sidetone write is added to device reconnection. These features have been verified with an emulated receiver and isolated APO configuration files. Listening and foreground switching on the actual headset remain to be tested.

### Portable audio profile files

Rename changes the saved profile's name without reapplying audio, losing its active status or changing the saved settings. Studio retains the profile's linked applications and default marker. The foreground watcher refreshes changed links. The profile's old name is available again after renaming.

Export uses the file picker to save a JSON document with `format: "openrazer-audio-profile"`, `version: 1`, the device protocol, profile name and audio settings. Only the saved levels, requested sidetone, independent EQs and enhancements are included. App paths and default/active markers are machine-specific and stay local. An export uses the saved profile values, so Windows levels changed outside Studio are captured in the profile when leaving it. The format is OpenRazer's own, independent of Razer's proprietary format. Imported documents must match the format, version and device protocol. The Studio file reader is bounded to 64 KiB, and the daemon validates every setting, including levels, EQ directions and bands, enhancement names and strengths, and sidetone. Import adds an inactive profile, using a numbered suffix for duplicate names within the 32-character name limit and enforcing the existing ten-profile limit. Applying it remains a separate explicit action, with the same endpoint and plugin preflight checks as an ordinary profile. A legacy profile must first be applied to populate its audio settings before exporting it.

The Studio file picker handles the selected paths locally, and the daemon RPCs carry the settings document only. Export writes a temporary sibling before atomically replacing the selected file. Invalid documents, a full store or failed disk replacement leave the existing profiles intact. The rename and import/export paths are tested with the emulated receiver and isolated files, including actual RPC transport, conflicting names, invalid content, persistence failure and reload. The application-link migration and bounded file reader/writer also have Studio unit tests.

### Foreground playback EQ overrides

The Sound tab now has independent app EQ rules. Choose an executable by name, from the running apps menu or using the file picker, and select Flat, Game, Movie, Music or Custom. Custom copies the currently applied output EQ bands. A separate switch enables these foreground rules. Normal full-profile rules remain available on the Profiles tab. The two mechanisms can coexist: a full profile may change its own settings, and the foreground EQ still overrides just the playback curve until its app loses focus.

The managed playback include keeps the regular profile EQ as its base and records the temporary override separately in validated metadata. The generated filters use exactly one playback EQ and recompute boost headroom while retaining the existing playback enhancements. The microphone include, endpoint gain, sidetone, and saved profile values never participate in the temporary override. Editing or switching a base profile underneath an active rule changes the saved base that will return when the rule ends. Export uses only base settings. Studio watches the foreground at one-second intervals, renews a five-second daemon lease while a rule applies, and explicitly clears it when the application loses focus, Studio is in front, or the feature is disabled. The daemon's maintenance poll clears expired leases even if Studio exits. Normal daemon shutdown, receiver removal and initialization also restore the base; initialization removes a stale override left by an interrupted daemon. Clearing the validated managed file works even if the APO endpoint is detached. User-edited or unrecognized configurations are preserved and can require manual repair, as with ordinary EQ Apply.

Emulator, scratch APO and Studio tests cover foreground rule selection and renewal, leaving apps, switching full profiles without losing the override, live base edits, independent microphone and enhancements, effective filter/headroom calculation, expiry, restoration and externally modified file rejection. The microphone mute status notice was removed from Studio for the 2020 receiver, matching the inspected Synapse 4 interface.

### Installed-game library

The Sound tab and the full-profile app-link dialog share a searchable installed-game picker. It discovers Steam's `libraryfolders.vdf` and `appmanifest_*.acf` files across configured libraries, Epic's `.item` manifests, and available GOG, Ubisoft, EA and known game-publisher Windows installation records. Entries are sorted by title and deduplicated by installation directory. The library loads existing Steam header/cover files locally and falls back to a game icon when unavailable. It searches only the recorded game directories, bounds directory traversal and metadata reads, skips helper programs and junctions, and prioritizes running executables or declared launch targets when available. Choose the actual game executable if a title has multiple candidates. Manual executable selection remains available for other launchers, unregistered games and alternate versions. Discovery runs off the UI thread when the picker is opened, caches the results for five minutes and supports manual refresh.

The saved rule includes the selected full executable path and game name. The foreground watcher prefers exact path matches before old file-name-only rules, so different games named `game.exe` can have independent settings. Discovery cannot create or change a rule until the user assigns it. The saved settings remain compatible with older rules and profiles. The library reads launcher metadata, installation registry entries, running-process paths, game directory entries and local cover files. It does not write to game installations, launch games or download covers. Registry and manifest formats vary between launchers and versions. The installed-game list is best-effort. Microsoft Store/Xbox packages without a readable executable are outside this discovery path.

Tests cover current and legacy Steam library layouts, incomplete Epic manifests, duplicate registrations, executable candidate selection, helper filtering, old settings deserialization, exact-path precedence and restoration when foreground leaves a linked game. A Studio capture with an isolated emulated receiver and the development computer's actual local installation records showed 34 installations, including Steam titles on multiple drives and a standalone World of Tanks installation with its 64-bit executable selected. The real headset's settings were not changed during the capture. A listening test of an applied library rule is still outstanding.

References:

- [Razer BlackShark V2 Pro (2020) master guide](https://dl.razerzone.com/master-guides/RazerSynapse3/BLACKSHARKV2PRO-00001320-en.pdf)
- [Microsoft Windows audio processing object architecture](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/audio-processing-object-architecture)
- [Microsoft endpoint volume controls](https://learn.microsoft.com/en-us/windows/win32/coreaudio/endpoint-volume-controls)
- [Microsoft WASAPI stream initialization](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize), [capturing a stream](https://learn.microsoft.com/en-us/windows/win32/coreaudio/capturing-a-stream) and [rendering a stream](https://learn.microsoft.com/en-us/windows/win32/coreaudio/rendering-a-stream)
- [Microsoft Windows sound settings URIs](https://learn.microsoft.com/en-us/windows/apps/develop/launch/launch-settings-app#sound)
- [Equalizer APO documentation](https://sourceforge.net/p/equalizerapo/wiki/Documentation/)
- [Equalizer APO configuration reference](https://sourceforge.net/p/equalizerapo/wiki/Configuration%20reference/)
- [Equalizer APO published effect GUIDs](https://github.com/mirror/equalizerapo/blob/master/helpers/RegistryHelper.h) and [endpoint effect properties](https://github.com/mirror/equalizerapo/blob/master/DeviceAPOInfo.cpp)
- [Equalizer APO VST integration](https://github.com/mirror/equalizerapo/blob/master/helpers/VSTPluginInstance.cpp) and [public VST ABI reference](https://github.com/RustAudio/vst-rs/blob/master/src/api.rs)
- [Martin, Noise power spectral density estimation based on optimal smoothing and minimum statistics](https://www.iks.rwth-aachen.de/publikationen/publications-detail//martin01c/) and [Cohen and Berdugo, Noise estimation by minima controlled recursive averaging](https://cris.technion.ac.il/en/publications/noise-estimation-by-minima-controlled-recursive-averaging-for-rob-2/)
