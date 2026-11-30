<p align="center"><img src="assets/VIceCapture.png" width="340" alt="VIce Capture"></p>

# VIce Capture

I built VIce Capture to play console games through a capture card on my PC. I wanted HDMI audio, a clean fullscreen picture, and control over how much latency I trade for smoother motion. The HD60 X and RTX 5070 Ti are my test setup. You can pick your own capture card, audio devices, and GPU.

## Start playing

Download the **Windows x64 ZIP** on the releases page and extract the entire folder. Double-click **VIce Capture.exe**. It opens a small preview with controls underneath. Press **F11** for fullscreen and move the pointer to the bottom edge to bring the controls back. Press **F10** or right-click for Settings. [Download VIce Capture](https://github.com/Loomirr/VIceCapture/releases/latest)

The ZIP includes NVIDIA Maxine VFG, RTX Video Super Resolution, DLSS Frame Generation, the AMD and Intel effects, and a quick-start guide. For a 30 FPS game at 90 FPS output, choose **Frame gen → NVIDIA VFG → Fixed → 3×** on a compatible RTX GPU. DLSS FG, FSR FG and XeSS-FG each support 2× in VIce. The AMD and Intel effects use the x64 Visual C++ v14 Redistributable. [Microsoft runtime download](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)

On an NVIDIA GPU, VIce selects the bundled runtimes automatically, including when upgrading from a release that found none. Open **Settings → Picture → NVIDIA runtimes** to see which features it found. You can use a separate Maxine installation with `sdk_dir` or `rtx_sdk_dir`. Driver and feature compatibility are checked when you turn an effect on. The bundled Maxine files come from NVIDIA’s Windows Video Effects package. [NVIDIA VFX package](https://pypi.nvidia.com/nvidia-vfx/)

Drag the **Settings** header to move the panel anywhere inside the app, including in fullscreen. Its position is saved when you release the mouse. **Center** restores the default placement, and **Esc** cancels a drag in progress.

The windowed preview defaults to **Fit whole frame**, with a small margin above the controls. The entire capture stays visible as you resize the window. For a centered crop that reaches the window edges, choose **Settings → Display → Windowed framing → Fill window**. Fullscreen fits the whole feed. Cinematic bars included in the HDMI picture may still be visible.

Hold **C** for a live split comparison. The left half shows the original capture at its native motion cadence, and the right half shows your active effects. Release **C** to return to the full processed picture. In **Settings → Compare**, put the original on the left, right, top, or bottom, move the divider from **5% to 95%**, and choose whether frame generation, DLSS 5, RTX video enhancement, and the preview filter appear on the effects side. These choices apply only while comparing. The default divider is **50%**.

The windowed control bar shows keyboard shortcuts on the left. To put FPS, latency, and system usage on the right side of the bar, choose **Settings → HUD → Windowed performance → Right dock**, enable **Performance overlay**, and select **Apply & save**. Press **O** to show or hide performance. Fullscreen uses your saved floating HUD position. Smaller windows put the shortcuts and readings below the controls. You can hide the shortcut legend under **Settings → Controls → Keyboard shortcuts**.

If you're building from source, use stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools, and the Windows SDK. Run `cargo build --release --locked`, then open `target\release\VIceCapture.exe`.

1. In **Settings → Capture**, choose your video input and audio devices. Select **USB capture mode** to pick a resolution, frame rate, and pixel format reported by the active card. Choose **Apply & save** to switch the live preview. When changing to a different video device, apply that device first to load its list. You can also enter dimensions and fractional rates by hand. The tab shows the native USB mode negotiated with the driver.
2. In **Frame gen → Output mode**, pick **60 FPS**, **90 FPS**, **120 FPS**, or **Fixed**. Select **Apply & save**. Press **G** during play to toggle frame generation.
3. Press **O** for the performance overlay. The baby-blue **Input** shows frames received from the card, with distinct pictures per second underneath. The hot-pink **Output** shows frames submitted to Windows, with your selected target or fixed multiplier underneath. The timing rows show generated FPS, skipped interpolation slots, and original-frame latency. Drag the body of the HUD to move it, or drag an edge or corner to resize it. Release to save the layout. To snap it back to a corner, choose **Settings → HUD → HUD position**.

The console can send **4K60 over HDMI** to an HD60 X and its passthrough display. For the PC preview, this card offers **3840 × 2160 at 25 or 30 FPS** and **2560 × 1440 at up to 60 FPS** over USB. For a 4K preview with 60 FPS output, choose **3840 × 2160 · 30 FPS · NV12** and set the frame generation target to **60 FPS**. A card that advertises a VIce Capture-compatible 4K60 USB mode will show it in the picker. To inspect the driver modes from the command line, run `VIceCapture.exe --list-devices` and `--device "your card" --list-modes`. [Elgato specifications](https://help.elgato.com/hc/en-us/articles/5293216945805-Elgato-Game-Capture-HD60-X-Technical-Specifications)

## Pick a frame rate

A console can send 60 HDMI frames a second while the game draws 30. Press **O** and look below the blue input number for **Est. game FPS**. VIce samples brightness across each captured picture before the preview can replace it, counts changes over about a second, and excludes generated pictures. A frozen scene reads **No picture change**. A moving HUD, capture noise or motion confined to a tiny area can affect the estimate. HDMI carries the final image, so the console’s internal render counter is unavailable.

| Distinct pictures on a 60 Hz feed | Target 60 | Target 90 | Target 120 |
| --- | --- | --- | --- |
| 30 FPS | 1 generated per original | 2 generated per original | 3 generated per original |
| 60 FPS | Originals only | 1 generated every other pair | 1 generated per original |

Target mode adjusts interpolation as the picture cadence changes. Maxine VFG and built-in optical flow support the full table. DLSS FG, FSR FG and XeSS-FG can add one picture per pair. V-Sync also caps the target at the display’s refresh rate. Choose **Fixed** for a constant 2×–8× multiplier. **Auto** tries NVIDIA Maxine VFG first on compatible hardware.

Under **Settings → HUD**, enable **Frame pacing graph** to see the last second of application Present intervals. Blue bars are originals, pink bars are generated, and white marks flag skipped interpolation slots. Each bin shows the longest interval in that slice of time, up to 50 ms. XeSS can submit additional frames internally and supplies only their count. Choose **Compact HUD** for one line with output FPS and latency. Hold **F6** to see your detailed readings while playing.

Press **F8** after a hitch to save the largest capture gap, largest application Present gap and skipped FG slots over the last five seconds. Reports are in the `hitches` folder beside your settings file.

Press **P** to save separate setups for 1440p60 and 4K30. **Save profile with → Capture + audio** stores the card, USB format, audio devices, monitor volume and audio delay alongside the picture settings. Press **1–9** to recall one while playing. Choose **Match input** when saving a profile to apply its effects and audio automatically when the card opens that USB mode. The first matching profile in list order wins. Cards that convert several HDMI signals to one USB mode expose only that USB mode to the app. Existing effects-only profiles keep their original behavior.

**Capture → Reconnect automatically** reopens the selected capture and audio devices when frames stop arriving and retries an audio endpoint that disconnects. A steady stream of identical pictures still counts as a connected card, including a “no signal” graphic generated by the card itself.

Turn on **Display → Remember window** to reopen on the last monitor at the same size, including a maximized window. Closing from fullscreen keeps the placement you used before entering fullscreen.

For a repeatable moving-scene test, run `VIceCapture.exe --test-pattern --test-pattern-cadence --background-test --seconds 17 --size 2560x1440 --fps 60 --framegen --engine nvidia --target-fps 90 --no-audio --no-vsync`. The picture changes at 30, 24, 20 and 60 FPS, then holds still, while the virtual card keeps delivering 60 frames per second. The console output reports capture, estimated game, output and generated FPS for each sample.

On an RTX 5070 Ti with a hidden 1440p output, a 60 Hz feed repeating each moving picture twice, Maxine Low and V-Sync off, **Target 90** and **Fixed 3×** both submitted **89.98 FPS**. Original-frame receipt to Present return measured **22.76 ms** and **22.78 ms** at p95, respectively, after the first two seconds. Target 90 with DLSS 5 at 1080p, 50% blend and NIS submitted **90.00 FPS at 22.78 ms p95**. In the mixed-cadence test, Target 90 stayed around 90 through steady 24 and 20 FPS motion. Original-frame latency reached **40.3 ms p95** across the variable run. These are software timings from a synthetic scene.

**Frame gen → VFG rate priority** defaults to **Frame rate**. After repeated missed inference deadlines, VFG can step from High to Medium or Low. Switching models can briefly pause the picture. The overlay shows the active model, and your profile keeps the quality you picked. Choose **Keep quality** to hold that model. If the GPU still runs over budget, VIce Capture can reduce the number of intermediate frames temporarily and retry. A single late frame can skip its slot while later frames in the same pair still get a chance.

With **Frame rate** selected, Maxine can run RTX once per capture and generate the intermediate pictures from those enhanced frames. This path applies when the RTX output is at or below the capture resolution. For example, a 4K30 input and **Picture → Output height → 1440** will process RTX and interpolate at 1440p. The HUD shows **RTX first at 1440p**. Fixed 3× aims for 90 total FPS on that feed, with 30 originals and 60 generated frames. **Keep quality** preserves full capture resolution for interpolation and applies RTX to each output. Upscaling above the capture resolution also applies RTX to each output. Denoise and Deblur operate at capture resolution.

In two 16-second background runs on the 5070 Ti, the previous path averaged **37.6 output FPS** and the revised path averaged **84.1**. Original-frame receipt to Present p95 fell from **48.6 ms to 29.8 ms**. Both used a moving 4K30 RGB test pattern, fixed 3×, V-Sync on, RTX Streaming Medium at 50% with 1440p requested, and DLSS 5 at 1080p. The first three seconds were excluded. A separate live preview was sharing the GPU throughout.

On my 5070 Ti, a moving 4K30 pattern with V-Sync on reproduced the old 120-target issue at **29.7 FPS**. With rate priority enabled, VFG went from High to Medium and submitted **118–119 FPS** after warm-up. On the same input, a 120 target with DLSS FG, FSR 3.1 FG or XeSS-FG delivers around 60 FPS because each currently generates one intermediate frame per pair.

### What it costs on an RTX 5070 Ti

My HD60 X delivered 1080p60 NV12 with 30 distinct pictures per second. I ran each mode twice for ten seconds with NVIDIA VFG Low, RTX upscaling off, and V-Sync off. The second round reversed the test order. The figures below exclude the first two seconds of each run.

| Mode | Submitted FPS | Original frame latency, p95 |
| --- | ---: | ---: |
| Fixed 2× | 60.01 | 17.21–17.22 ms |
| Target 60 | 60.00–60.01 | 17.19–17.20 ms |
| Target 120 | 120.00–120.01 | 25.56–25.57 ms |

Target 60 matched fixed 2× to within **0.03 ms**. Target 120 submitted twice as many frames and held the newest original roughly **8.4 ms** longer. A controlled pattern with 30 unique frames on a simulated 60 Hz feed reproduced the same tradeoff. The timer starts when the app receives a frame and stops when Windows returns from Present. USB capture, display scanout, and controller input sit outside that measurement.

To try it on your own setup, run the PowerShell 7 benchmark below. Add `-Live` for the real card and keep the same scene moving throughout the test. CSVs include original and generated submissions. With XeSS-FG the original row also records how many additional frames its swap chain submitted.

For a hidden run with the saved settings, use `VIceCapture.exe --test-pattern --background-test --seconds 15 --timing-csv timing.csv`. This uses a moving synthetic feed and leaves the capture card free.

```powershell
& '.\Measure Frame Generation.ps1'
```

## Experimental frame generation

In **Settings → Frame gen → Engine**, choose **NVIDIA DLSS FG**, **AMD FSR 3.1 FG**, or **Intel XeSS-FG**, then **Apply & save**. Each runs on the GPU selected for the preview. All three support one intermediate frame per distinct input pair in this build. A 30 FPS game can reach 60 FPS, and a 60 FPS game can reach 120 FPS. Quick profiles remember the engine.

HDMI gives us the finished picture. VIce Capture estimates motion from successive captures and supplies a flat depth plane. Fine HUD text, disocclusions, and fast pans are good places to look for artifacts. **Generation quality** changes the motion estimator’s search range. **Scene-cut detection** can skip interpolation across a cut. DLSS and FSR feed the existing preview filters and RTX Video Super Resolution. XeSS-FG uses Intel’s own presentation and timing, with linear scaling and RTX video enhancement off. Its split view composites the original as an opaque layer over the interpolated scene. Rebuild an older optional effects pack to enable XeSS comparison. [Intel’s UI composition guide](https://github.com/intel/xess/blob/main/doc/xess_fg_developer_guide_english.md#ui-composition-modes)

The optional effects pack uses AMD FSR SDK 2.4.0. On the RTX 5070 Ti it supports FSR 3.1.6 temporal upscaling and frame generation. AMD's newer FSR 4.1.2 upscaler requires supported Radeon hardware, and the FSR 4.0.2 frame generator requires an RX 9000-series GPU or later. [AMD GPU support](https://gpuopen.com/amd-fsr-sdk/)

To build the optional effects pack on Windows x64, install Git with Git LFS, Python 3.9+, and the Visual Studio C++ desktop tools with CMake and a Windows SDK. Run the following commands in the repository root. The installer fetches pinned SDK revisions from the vendors and places the native bridge and runtimes in `runtime/framegen`. For a portable setup, keep that folder beside the EXE. Once fetched, `python effects/build.py --offline` rebuilds the bridge locally. [NVIDIA DLSS SDK](https://github.com/NVIDIA/DLSS) · [AMD FidelityFX SDK](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK) · [Intel XeSS SDK](https://github.com/intel/xess)

```powershell
python effects/build.py
cargo build --release --locked
```

### 4K30 to 60 FPS on the RTX 5070 Ti

With a moving 4K pattern, V-Sync off, and a windowed preview, all four engines submitted 59–60 FPS. The first timing column measures original-frame receipt to the return from Present in a 12-second run. For the second, I measured when the original bar first appeared in a sampled row of the Windows desktop. Those ranges cover two separate runs in opposite order.

| Engine | App receipt → Present return, p95 | App receipt → desktop observation, p95 |
| --- | ---: | ---: |
| NVIDIA Maxine VFG Low | 17.25 ms | 22.6–23.9 ms |
| NVIDIA DLSS FG | 17.22 ms | 19.7–22.6 ms |
| AMD FSR 3.1 FG | 17.22 ms | 21.8–22.3 ms |
| Intel XeSS-FG | 3.64 ms | 25.3–26.5 ms |

Intel’s proxy returns while presentation continues. The desktop observation gives all four engines the same endpoint and includes Windows composition and the sampling delay. It excludes HDMI capture, controller input and panel response. The moving edge advanced in half-steps with each experimental engine. Complex game scenes still need visual testing.

To repeat the software timing run for one engine, pass `-Engine dlss`, `fsr31`, or `xess` to the benchmark. For example, `& '.\Measure Frame Generation.ps1' -Engine fsr31 -Size 3840x2160 -InputFps 30 -PatternRepeat 1` tests a moving 4K30 picture.

### Experimental DLSS 5 picture enhancement

Open **Settings → Picture → DLSS 5 neural rendering** and select **Apply & save**. The effect starts off. Choose a working size up to **720p** or **1080p** and set **DLSS 5 blend** from 0 to 100%. The default is 720p at 50%. Zero bypasses inference. Quick profiles remember all three choices.

VIce Capture sends a downsampled SDR picture, estimated motion and flat depth to Direct3D 12 on the selected NVIDIA GPU. It blends the returned enhancement into the original-resolution capture before frame generation. A repeated picture can reuse the previous result. Scene cuts and long gaps reset the model's history.

Choose **Settings → Picture → Set up DLSS 5** to get NVIDIA’s x64 RTX Remix 1.6.1 release directly from NVIDIA’s GitHub. The one-time download is **531 MiB** and needs about **800 MiB** free while it runs. VIce checks the archive and model against pinned SHA-256 hashes, keeps the original signed model in your Windows account and selects it automatically. When the detected features include **DLSS 5**, turn neural rendering on and choose **Apply & save**. [NVIDIA RTX Remix 1.6.1](https://github.com/NVIDIAGameWorks/rtx-remix/releases/tag/remix-1.6.1)

For offline setup, put the original x64 `nvngx_dlssnr.dll` in `runtime/neural-rendering` beside the EXE and choose **Scan again**. The original signed model from Veyra 2.2.1’s `runtime/experimental/nr-original` folder also worked on the 5070 Ti. An explicit `neural_runtime_dir` or `VICE_CAPTURE_NR_DIR` overrides discovery. DLSS Frame Generation uses the bundled SDK model by default and accepts a `dlss_fg_runtime_dir` override. [NVIDIA DLSS SDK](https://github.com/NVIDIA/DLSS)

Veyra 2.2.1 encodes its working picture into a color texture, supplies motion and depth guidance to NVIDIA's neural renderer, then decodes and blends the result. Frame generation can follow that stage. Veyra can also reuse the previous enhancement on some preview frames and align it to the current picture with optical flow. HDMI supplies finished pixels, so our capture path has to estimate the motion guidance a game integration would normally get from the engine. [Veyra processing pipeline](https://github.com/Likely7/Veyra-NRVideo/blob/b9cc86aa9f68462ea740afe6104db4d5ce227aeb/src/pipeline/NrInstance.cpp) · [Veyra's preview reuse](https://github.com/Likely7/Veyra-NRVideo/blob/b9cc86aa9f68462ea740afe6104db4d5ce227aeb/docs/NR_INFERENCE_REUSE_2026-11-07.md) · [Veyra parameter bindings](https://github.com/Likely7/Veyra-NRVideo/blob/b9cc86aa9f68462ea740afe6104db4d5ce227aeb/include/veyra/ngx/DlssNrParameters.h) · [NVIDIA's technical overview](https://developer.nvidia.com/blog/whats-new-for-game-developers-dlss-5-with-3d-guided-neural-rendering-nvidia-ace-updates-and-new-rtx-kit-capabilities/)

A standalone Direct3D 12 test on the 5070 Ti loaded the original NVIDIA-signed DLSSNR 310.8.0.0 runtime from the local Veyra installation and created NGX feature 18 with VIce Capture's own project ID. It evaluated a synthetic color pattern with zero motion and flat depth. Readback confirmed changed RGB pixels at every resolution. The timer covers the evaluate call through GPU completion. Each row uses 30 samples after four warm-ups.

| Working resolution | Median | p95 |
| --- | ---: | ---: |
| 720p | 3.21 ms | 3.89 ms |
| 1080p | 4.90 ms | 5.62 ms |
| 1440p | 7.37 ms | 8.37 ms |
| 4K | 17.08 ms | 17.73 ms |

These are isolated model timings. A separate hidden test sends synthetic captures through VIce Capture's upload, motion guidance, D3D12 renderer, and final blend on the 5070 Ti. It checks output pixels at 0%, 50%, and 100%, including a repeated picture and a moving pattern. HDMI-to-screen latency and gameplay image quality with DLSS 5 still need a live comparison.

## Picture, audio, and controls

| Feature | Where to find it |
| --- | --- |
| RTX Video Super Resolution | Press **R** to toggle. Hold **C** to compare the original capture and processed output. Set model, strength, and output height in **Picture**. **Compare latency** measures RTX off and on using the current feed. |
| Spatial upscaling | In **Display → Preview filter**, choose **AMD FSR 1** or **NVIDIA Image Scaling (NIS)**. Each has its own 0–100% sharpness slider and number box, saved with your quick profiles. Press **S** to cycle filters or hold **C** to compare the processed image with the original. |
| Temporal upscaling | Choose **AMD FSR 3.1.6 (experimental)** in the same menu. The optional effects pack runs it on the selected preview GPU. It has its own sharpness slider, number box and profile setting. |
| Frame generation tuning | Choose the engine, quality, duplicate sensitivity, inference budget, and NVIDIA scene-cut detection in **Frame gen**. |
| Quick profiles | Press **P** to create a named preset from your current picture and frame generation settings. Use, update, rename, delete, or reorder saved profiles here. **1–9** recall the first nine in list order. |
| Audio and overlay | Drag the volume slider or click its number and type a level. **M** mutes. **↑ / ↓** use the step you set under **Controls**. Set audio delay under **Display**. **HUD** selects timing, CPU, RAM, GPU load, and VRAM. |

Percentage settings have a slider and a number box. For an exact RTX strength, DLSS 5 blend, filter sharpness, or compare position, type the value and choose **Apply & save**.

NIS runs on the final picture, including generated frames. It uses NVIDIA’s spatial upscaler up to 2× per dimension and the display’s linear filter for any remaining enlargement. At native size it uses NVIDIA’s sharpening pass. With a smaller window, it shrinks the picture first. NIS defaults to 50% sharpness and works independently of RTX Video Super Resolution. XeSS-FG uses its own presentation path. [NVIDIA Image Scaling SDK 1.0.3](https://github.com/NVIDIAGameWorks/NVIDIAImageScaling/tree/35e13ba316c98eeecf16f37eae70ce88019911f6) · [NIS license](third_party/nis/licence.txt)

NVIDIA VFG and RTX Video Super Resolution use the Maxine runtime included in the Windows release. For source builds, you can point `--sdk-dir` at the extracted release’s `runtime/nvidia-vfg` folder. FSR 1 and the built-in optical-flow engine also work on supported non-NVIDIA GPUs. [NVIDIA VFG documentation](https://docs.nvidia.com/maxine/vfx/latest/Filters/VideoFrameGeneration.html) · [AMD FSR 1 source](https://github.com/GPUOpen-Effects/FidelityFX-FSR/tree/a21ffb8f6c13233ba336352bdff293894c706575) · [FSR license](third_party/fsr1/license.txt)

**Settings → HUD** shows the GPU driving the preview. To require a specific adapter, set `render_adapter` to its full name, such as `NVIDIA GeForce RTX 5070 Ti`. The app reads `settings.local.json` beside the EXE, or at the repository root for a standard source build. With no local file it uses `%LOCALAPPDATA%\ViceCapture\settings.json`. An explicit `--config` takes precedence.

### Experimental FSR 3.1.6 on HDMI

FSR processes each presented picture, including frames made by NVIDIA VFG. A 1440p capture can be reconstructed at 4K. When the preview is smaller than the capture, VIce downsamples first and runs FSR at the preview resolution. The app estimates motion between pictures, supplies a flat depth plane and uses zero camera jitter. Fast pans, transparent effects and fine HUD text can show ghosting. Hold **C** for a split comparison. [AMD’s temporal upscaling guide](https://gpuopen.com/manuals/fsr_sdk/techniques/super-resolution-upscaler/)

Use `--scale fsr31 --fsr31-sharpness 50` for a repeatable run. If the optional provider is missing, live playback uses linear scaling and shows the reason under **Display**. Timed tests report the failure.

## NIS and FSR 1 at 3× on the RTX 5070 Ti

The hidden benchmark fed a moving 30 FPS pattern to NVIDIA VFG and rendered a 3840×2160 preview. Both filters used 50% sharpness. V-Sync and VFG frame-rate priority were on. Each row combines two 18-second runs with the first four seconds removed. The live player shared the GPU. Latency measures original-frame receipt to the return from Present.

| Capture and effects | Preview filter | Output FPS | Latency p95 |
| --- | --- | ---: | ---: |
| 1440p30 with frame generation | FSR 1 | 88.1 | 23.0 ms |
| 1440p30 with frame generation | NIS | 87.1 | 22.8 ms |
| 4K30 with DLSS 5 at 1080p and RTX Streaming Medium at 1440p | FSR 1 | 85.8 | 29.1 ms |
| 4K30 with DLSS 5 at 1080p and RTX Streaming Medium at 1440p | NIS | 83.6 | 30.3 ms |

A separate D3D11 timestamp test timed just the filter and final blit at 1440p → 4K. NIS took 0.23–0.26 ms per frame and FSR 1 took 0.24–0.38 ms across four batches each. With frame generation and both enhancements running, FSR 1 delivered the higher average output rate and lower p95 latency in the moving-pattern benchmark above.

To compare filters with your saved effects, run the same command once with `--scale fsr1` and once with `--scale nis`. The hidden output size makes the comparison independent of the desktop and window size.

```powershell
& '.\VIce Capture.exe' --background-test --test-pattern --test-output-size 3840x2160 --seconds 18 --size 3840x2160 --fps 30 --framegen --engine nvidia --fg-multiplier 3 --scale nis --nis-sharpness 50 --fsr-sharpness 50 --no-audio --timing-csv nis-run.csv
```

### DLSS 5 and fixed 3× with RTX Video Super Resolution off

With DLSS 5 at 1080p and 100% blend, NVIDIA VFG fixed at 3×, and each filter at 50% sharpness, these were the results on the RTX 5070 Ti. Each cell combines two hidden 18-second moving-pattern runs after a four-second warm-up. Latency is original-frame receipt to Present return at p95. All six combinations retained 30 original FPS.

| Capture → preview | FSR 1 | NIS | FSR 3.1.6 temporal |
| --- | ---: | ---: | ---: |
| 4K30 → 1440p | 86.4 FPS / 22.8 ms | 80.5 FPS / 22.8 ms | 82.1 FPS / 24.3 ms |
| 1440p30 → 4K | 89.5 FPS / 22.8 ms | 89.8 FPS / 22.8 ms | 89.6 FPS / 24.2 ms |

At 4K input on a 1440p display, FSR 1 uses linear downsampling, NIS sharpens the reduced image, and FSR 3.1.6 runs temporal reconstruction at 1440p. The 1440p-to-4K row measures enlargement for all three.

## Earlier live measurements

On the HD60 X at 1080p60, RTX Streaming Medium upscaling to 1440p raised receipt-to-Present p95 from **0.21 to 2.75 ms** with frame generation off. Both halves submitted 60 FPS. A separate RAM test measured **66 MiB** resident with RTX off and **278 MiB** on. Run `Measure RTX Latency.ps1 -Live` to repeat the comparison.

At 4K30 with NVIDIA Medium 2×, VIce Capture measured **17.32 ms** original-frame p95 at 59.63 submitted FPS. Veyra 2.2.1's log showed **24.27 ms** at about 60 FPS on the same setup. The two apps start their timers at different points in the capture path, so treat this as a software timing comparison. For controller-to-screen latency, film the input and the display together.
