<p align="center"><img src="assets/VIceCapture.png" width="340" alt="VIce Capture"></p>

# VIce Capture

I built VIce Capture to play console games through a capture card on my PC. I wanted HDMI audio, a clean fullscreen picture, and control over how much latency I trade for smoother motion. The HD60 X and RTX 5070 Ti are my test setup. You can pick your own capture card, audio devices, and GPU.

## Start playing

On Windows, double-click **VIceCapture.exe**. It opens a small preview with controls underneath. Press **F11** for fullscreen and move the pointer to the bottom edge to bring the controls back. Press **F10** or right-click for Settings.

If you're building from source, use stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools, and the Windows SDK. Run `cargo build --release --locked`, then open `target\release\VIceCapture.exe`.

1. In **Settings → Capture**, choose your video input and audio devices. Select **USB capture mode** to pick a resolution, frame rate, and pixel format reported by the active card. Choose **Apply & save** to switch the live preview. When changing to a different video device, apply that device first to load its list. You can also enter dimensions and fractional rates by hand. The tab shows the native USB mode negotiated with the driver.
2. In **Frame gen → Output mode**, pick **60 FPS**, **120 FPS**, or **Fixed**. Select **Apply & save**. Press **G** during play to toggle frame generation.
3. Press **O** for the performance overlay. **Capture** counts samples from the card, **Unique** estimates how many contain a new picture, and **Output** counts frames submitted to Windows. A still scene can show very low unique FPS.

The console can send **4K60 over HDMI** to an HD60 X and its passthrough display. For the PC preview, this card offers **3840 × 2160 at 25 or 30 FPS** and **2560 × 1440 at up to 60 FPS** over USB. For a 4K preview with 60 FPS output, choose **3840 × 2160 · 30 FPS · NV12** and set the frame generation target to **60 FPS**. A card that advertises a VIce Capture-compatible 4K60 USB mode will show it in the picker. To inspect the driver modes from the command line, run `VIceCapture.exe --list-devices` and `--device "your card" --list-modes`. [Elgato specifications](https://help.elgato.com/hc/en-us/articles/5293216945805-Elgato-Game-Capture-HD60-X-Technical-Specifications)

## Pick a frame rate

A console can send 60 HDMI frames a second while the game draws 30. Target mode checks for repeated pictures before choosing how much to interpolate.

| Distinct game frames | Target 60 | Target 120 |
| --- | --- | --- |
| 30 FPS on a 60 Hz feed | One generated frame between originals | Three generated frames between originals |
| 60 FPS on a 60 Hz feed | Present each original immediately | One generated frame between originals |

With V-Sync on, the display's refresh rate limits the target. A 120 Hz or faster display can show all 120 frames. When a generated frame misses its deadline, the viewer prioritizes the original. You can switch output modes while the NVIDIA model stays loaded. **Fixed** gives you the usual 2×–8× multiplier and your choice of native cadence or repeat detection. **Auto** tries NVIDIA Maxine VFG on a compatible GPU, then the built-in optical-flow shader.

### What it costs on an RTX 5070 Ti

My HD60 X delivered 1080p60 NV12 with 30 distinct pictures per second. I ran each mode twice for ten seconds with NVIDIA VFG Low, RTX upscaling off, and V-Sync off. The second round reversed the test order. The figures below exclude the first two seconds of each run.

| Mode | Submitted FPS | Original frame latency, p95 |
| --- | ---: | ---: |
| Fixed 2× | 60.01 | 17.21–17.22 ms |
| Target 60 | 60.00–60.01 | 17.19–17.20 ms |
| Target 120 | 120.00–120.01 | 25.56–25.57 ms |

Target 60 matched fixed 2× to within **0.03 ms**. Target 120 submitted twice as many frames and held the newest original roughly **8.4 ms** longer. A controlled pattern with 30 unique frames on a simulated 60 Hz feed reproduced the same tradeoff. The timer starts when the app receives a frame and stops when Windows returns from Present. USB capture, display scanout, and controller input sit outside that measurement.

To try it on your own setup, run the PowerShell 7 benchmark below. Add `-Live` for the real card and keep the same scene moving throughout the test. CSVs include an entry for each presented frame.

```powershell
& '.\Measure Frame Generation.ps1'
```

## Picture, audio, and controls

| Feature | Where to find it |
| --- | --- |
| RTX Video Super Resolution | Press **R** to toggle. Hold **C** to see the original, then release to restore RTX. Set model, strength, and output height in **RTX video**. **Compare latency** measures RTX off and on using the current feed. |
| FSR 1 spatial upscaling | Select **Display → Preview filter → FSR 1** and adjust sharpness. It runs on the selected GPU, including GeForce. |
| Frame generation tuning | Choose the engine, quality, duplicate sensitivity, inference budget, and NVIDIA scene-cut detection in **Frame gen**. |
| Quick profiles | Press **P** to name and store three effects presets. Press **1–3** to recall one during playback. |
| Audio and overlay | **M** mutes and **↑ / ↓** adjust volume. Set audio delay under **Display**. **Controls** sets the hover bar's edge and timeout. **HUD** selects timing, CPU, RAM, GPU load, and VRAM. |

NVIDIA effects require a compatible Maxine Video Effects runtime installed separately. Set `sdk_dir` in the settings file or pass `--sdk-dir`. Use `rtx_sdk_dir` if your VSR runtime lives elsewhere. FSR 1 and the built-in optical-flow engine work without a Maxine installation. [NVIDIA VFG documentation](https://docs.nvidia.com/maxine/vfx/latest/Filters/VideoFrameGeneration.html) · [AMD FSR 1 source](https://github.com/GPUOpen-Effects/FidelityFX-FSR/tree/a21ffb8f6c13233ba336352bdff293894c706575) · [FSR license](third_party/fsr1/license.txt)

**Settings → HUD** shows the GPU driving the preview. To require a specific adapter, set `render_adapter` to its full name, such as `NVIDIA GeForce RTX 5070 Ti`. The app reads `settings.local.json` beside the EXE, or at the repository root for a standard source build. With no local file it uses `%LOCALAPPDATA%\ViceCapture\settings.json`. An explicit `--config` takes precedence.

## Earlier live measurements

On the HD60 X at 1080p60, RTX Streaming Medium upscaling to 1440p raised receipt-to-Present p95 from **0.21 to 2.75 ms** with frame generation off. Both halves submitted 60 FPS. A separate RAM test measured **66 MiB** resident with RTX off and **278 MiB** on. Run `Measure RTX Latency.ps1 -Live` to repeat the comparison.

At 4K30 with NVIDIA Medium 2×, VIce Capture measured **17.32 ms** original-frame p95 at 59.63 submitted FPS. Veyra 2.2.1's log showed **24.27 ms** at about 60 FPS on the same setup. The two apps start their timers at different points in the capture path, so treat this as a software timing comparison. For controller-to-screen latency, film the input and the display together.
