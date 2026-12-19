# BlackShark V2 Pro (2020) audio support

This checklist covers the Sound, Enhancement, Mic and Power tabs of Synapse 4 as observed on the connected receiver `1532:0528` on 2026-12-19. THX Spatial Audio and the Demo tab are outside the requested scope.

## Sound

- [x] Stereo playback via the Windows USB audio endpoint.
- [x] Output volume with live Windows endpoint readback.
- [x] Open the Windows volume mixer and sound settings from Studio.
- [ ] Ten-band output equalizer (31, 63, 125, 250 and 500 Hz; 1, 2, 4, 8 and 16 kHz; ±12 dB), with Game, Movie, Music and Custom presets and reset.
- [ ] Assign output EQ presets to individual games and programs, with foreground application switching.
- [ ] Save and select local audio profiles.

## Enhancement

- [ ] Bass boost with strength control.
- [ ] Audio normalization with strength control.
- [ ] Voice clarity with strength control.

## Microphone

- [x] Hardware microphone input gain (0–100), with live readback.
- [x] Sidetone enable, disable and level (0–100), with Apply. Audible on/off behavior was confirmed on the physical headset.
- [ ] Voice gate with adjustable threshold.
- [ ] Microphone test with user-initiated playback of the processed microphone signal.
- [ ] Ten-band microphone equalizer (31 Hz–16 kHz, ±12 dB), with Default, Mic Boost, Broadcast, Conference and Custom presets and reset.
- [ ] Microphone volume normalization with strength control.
- [ ] Microphone voice clarity with strength control.
- [ ] Microphone noise suppression with strength control.

The physical mute button remains operational on the headset. During hardware testing it did not produce a readable HID or Windows microphone status change. Studio identifies that limitation. Live sidetone readback is also unverified, so Studio shows the last requested value.

## Power

- [x] Automatically switch off after 15, 30, 45 or 60 minutes, or disable the timer. All settings were written and read back on the physical receiver.
- [x] Battery percentage, charging state and last reliable percentage during charging.
- [x] Recognise the charging USB interface and refresh the sleep timer after reconnection.
- [ ] Observe actual automatic shutdown after 15 minutes without playback or microphone use.
- [ ] Repeat the charging-interface detection test with the physical USB data cable connected.

## Windows audio processing

USB captures establish that the receiver accepts hardware sidetone and timer settings. Playback and microphone EQ changes in Synapse produced no corresponding hardware commands. The expanded scope therefore requires host-side audio processing on Windows.

The implementation should first use a device-scoped audio processing object (APO) for the actual render and capture endpoints, including evaluation of the open-source Equalizer APO engine as an optional backend. This can implement processing for shared-mode Windows applications without routing the user's audio through another default device. Exclusive and raw-mode playback/capture require separate verification. The existing HID daemon and hardware controls remain independent of the audio processor.

Implement and verify the two equalizers first, then the bass and voice filters, dynamics processing and microphone noise suppression. Presets should use independently designed curves and be adjustable. Verify the effects with synthetic audio signals and frequency-response/level measurements before enabling an effect on real audio. The microphone test must be initiated by the user. No new effect should change audio until the user applies it.

References:

- [Razer BlackShark V2 Pro (2020) master guide](https://dl.razerzone.com/master-guides/RazerSynapse3/BLACKSHARKV2PRO-00001320-en.pdf)
- [Microsoft Windows audio processing object architecture](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/audio-processing-object-architecture)
- [Microsoft endpoint volume controls](https://learn.microsoft.com/en-us/windows/win32/coreaudio/endpoint-volume-controls)
- [Microsoft Windows sound settings URIs](https://learn.microsoft.com/en-us/windows/apps/develop/launch/launch-settings-app#sound)
- [Equalizer APO documentation](https://sourceforge.net/p/equalizerapo/wiki/Documentation/)
