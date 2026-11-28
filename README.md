# Vice Capture

A low-latency Windows capture-card viewer written in Rust. Play a console in a small window with HDMI audio, or go fullscreen with hover controls. Optional GPU upscaling and frame generation work on the incoming video.

## Build and run

Install the stable Rust MSVC toolchain, Visual Studio C++ build tools, and the Windows SDK. Run these commands from the repository directory.

```powershell
cargo build --release --locked
& '.\Start Vice Capture.cmd'
```

The launcher uses `settings.local.json` next to the source. Launching the executable directly uses `%LOCALAPPDATA%\ViceCapture\settings.json` unless you supply `--config`. NVIDIA effects need a compatible Maxine Video Effects runtime, supplied separately. The built-in optical-flow engine and FSR 1 scaler work without it.

## Choose the input

Open **Settings → Capture** to select a Media Foundation video input, its WASAPI audio input, and your playback device. Set the requested resolution, frame rate, and pixel format. **Allow nearest mode** lets the viewer use the closest size and rate the driver exposes. Apply the changes to reopen the stream. The tab shows the negotiated format. Reopen the Capture tab to refresh the device list after connecting new hardware.

The default is an Elgato HD60 X at 1080p60 SDR, with audio sent to the Windows default output. This card also supports 1440p60 and 4K30 capture. Its HDMI passthrough supports 4K60. Other cards depend on the modes their Windows driver exposes. [Elgato HD60 X specifications](https://help.elgato.com/hc/en-us/articles/5293216945805-Elgato-Game-Capture-HD60-X-Technical-Specifications)

```powershell
.\target\release\vice-capture.exe --list-devices
.\target\release\vice-capture.exe --device "Elgato HD60 X" --list-modes
.\target\release\vice-capture.exe --size 3840x2160 --fps 30 --fullscreen --framegen --cadence native
```

The renderer prefers the high-performance adapter on systems that support DXGI GPU preference. To require a specific GPU, set `render_adapter` in the JSON configuration to its full adapter name, or pass `--render-adapter "NVIDIA GeForce RTX 5070 Ti"`. If the pinned adapter is unavailable, the viewer reports the error at startup. **Settings → HUD** shows the active adapter.

## Playback controls

| Control | Action |
| --- | --- |
| **F11** or **Enter** | Toggle fullscreen. **Esc** closes Settings or exits fullscreen. |
| **F10** or right-click | Open Settings. **Apply & save** activates and persists your changes. |
| **R** / hold **C** | Toggle RTX / temporarily view the same feed with RTX bypassed. Release **C** to restore it. |
| **G** | Toggle the selected frame-generation engine and multiplier. |
| **P** / **1**, **2**, **3** | Open Profiles / recall a slot for this session. |
| **S** | Cycle Nearest, Linear, Sharp, and FSR 1 display scaling. |
| **O** / **H** | Toggle the performance HUD / fullscreen control bar. |
| **M** / **↑**, **↓** | Mute / adjust HDMI volume. |

The window opens at 860 × 560 with controls below the picture. Customize window size, fullscreen toolbar edge and hide delay in Settings. In **Profiles**, name a slot and select **Store** to save the current effects, or **Use** to apply and save a slot. Profiles contain frame generation, RTX, display scaling, and V-Sync. Capture devices, audio routing, and HUD preferences are configured independently.

## Picture and frame generation

- **Frame gen** offers NVIDIA Maxine VFG and a built-in GPU optical-flow shader. **Auto** tries NVIDIA on a compatible adapter and falls back to the shader. Choose a 2×–8× multiplier, quality, duplicate sensitivity, inference budget, and NVIDIA scene-cut detection. A 30 FPS game in a 60 Hz feed benefits from duplicate detection. Use native cadence when the card already captures at the game's frame rate. The viewer favors original frames when interpolation misses its presentation slot.
- **RTX video** offers upscale, streaming, high-bitrate game, denoise, and deblur models. Set strength, supported model quality, and target height. Use zero for monitor height. Denoise and deblur run at input resolution. Set `sdk_dir`, `--sdk-dir`, or `VICE_CAPTURE_NVIDIA_SDK` to the Maxine runtime. `rtx_sdk_dir` can point to a separate VSR runtime containing `nvVFXVideoSuperRes.dll` and `nvngx_vsr.dll`.
- **Display → FSR 1** applies AMD's spatial upscaler and sharpening when enlarging the preview. Adjust **FSR 1 sharpness** from 0 to 100. Zero keeps the upscaling pass and disables sharpening. Both stages run on the selected D3D11 GPU, including GeForce. The implementation uses AMD's MIT-licensed EASU and RCAS headers. [Upstream source](https://github.com/GPUOpen-Effects/FidelityFX-FSR/tree/a21ffb8f6c13233ba336352bdff293894c706575) · [License](third_party/fsr1/license.txt)

## FPS, latency, and RAM

**Capture FPS** counts samples arriving from the card, including repeated images. **Unique FPS** estimates visually distinct incoming frames from sampled luminance and the duplicate threshold. Static scenes can approach zero. **Output FPS** counts original and generated frames submitted to DXGI. The HUD can also show system CPU, system RAM, app working set, GPU load, and dedicated VRAM.

In **Settings → RTX video → Compare latency**, keep the same scene playing through both halves. The viewer warms up for two seconds and measures for five seconds with RTX bypassed, then repeats with RTX active. It displays the change in original-frame receipt-to-Present p95, output FPS, replacements, and skipped interpolations. Finishing or canceling restores your RTX preference.

A live HD60 X 1080p60 NV12 test on an RTX 5070 Ti with frame generation off and RTX Streaming Medium at 1440p measured **0.21 ms off and 2.75 ms on**. Both halves submitted 60.0 FPS with zero capture replacements. In a separate two-process run, median resident RAM was **66 MiB off and 278 MiB on**. The included PowerShell 7 script repeats the timing and RAM test.

```powershell
& '.\Measure RTX Latency.ps1' -Live
```

Omit `-Live` to run a generated test pattern. For per-frame traces, use `--seconds 20 --timing-csv preview.csv`. Software timing starts when the app receives a sample and ends when DXGI Present returns. Measuring controller-to-screen latency requires an external measurement such as filming the input and both displays.

### Comparison with Veyra

On the same HD60 X and RTX 5070 Ti, a previous live 4K30 run with NVIDIA Medium 2× yielded 17.32 ms original receipt-to-Present p95 in Vice Capture, with 393 originals, 392 generated frames, and 59.63 submitted FPS after warm-up. Veyra 2.2.1's existing log showed 24.27 ms (median of its last 15 rolling callback-to-Present p95 readings) at approximately 60 FPS. The apps start timing at different capture boundaries. For repeatable comparisons, match the console scene, capture format, refresh rate, fullscreen state, and effects.

Run `vice-capture.exe --help` for all command-line options.
