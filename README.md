<p align="center"><img src="assets/VIceCapture.png" width="340" alt="VIce Capture"></p>

# VIce Capture

VIce Capture is a low-latency Windows app written in Rust for playing console games through a capture card. You can play with the original picture and HDMI audio, then turn on upscaling or frame generation as you like. I test it with an Elgato HD60 X and an RTX 5070 Ti.

## Start playing

1. Download the Windows x64 ZIP and extract the whole folder. [GitHub releases](https://github.com/Loomirr/VIceCapture/releases/latest)
2. Open **VIce Capture.exe**. The first launch adds a **VIce Capture** shortcut to your desktop. Extract future updates into the same folder to keep using that shortcut. Press **F10 → Capture**, choose your card and audio devices, then save your settings.
3. The line under the controls shows the live signal and effects, for example **1440p60 SDR → RTX Video HDR · DLSS 5 · 3× FG · FSR 1**. Click **Setup** or press **I** for the display, motion, picture, HUD protection, and replay details. Press **F11** for fullscreen. Hold **C** to compare the original picture with your effects.

## Picture and motion

- **Pause effects.** Use the button beside **Refresh card** to bypass picture enhancements, frame generation, and Night mode while capture, audio, and recording continue. **Settings → Playback → Idle pause** controls the timeout (5 minutes by default, 0 turns it off) and whether changes in the captured picture count as activity. Activity resumes an automatic pause. A manual pause stays on until you click **Resume effects**.
- **Frame Warp (experimental).** With frame generation on, open **F10 → Frame gen → Frame Warp**. Start with 8 ms and 70% strength. VIce estimates steady camera turns from the HDMI picture, so the controller can stay on your console. It cannot anticipate a new input. Reduce strength if the view jumps when you stop. **Advanced → Generated frames only** keeps original frames untouched. Disabled by default and unavailable with XeSS-FG.
- **90 FPS presentation timing.** With NVIDIA VFG, Target 90, and Vertical sync off, open **Settings → Frame gen → Advanced → Presentation timing**. **Low latency** presents real frames slightly earlier. **Fastest** can reduce the delay further with more uneven frame spacing. **Real frame first** presents the newest frame immediately and uses GPU optical flow to predict the remaining frames. It can distort motion around occlusions or sudden turns. NVIDIA VFG interpolation, Frame Warp, and Ghost reduction are bypassed while this mode is active. The choice is saved per profile.
- **Frame generation.** Pick a fixed multiplier or an output target in **Settings → Frame gen**. For a 30 FPS game on an RTX card, try **NVIDIA VFG → Fixed → 3×** for around 90 FPS. **Target 90** adjusts as the game’s frame rate changes. Enable scene-cut detection to skip interpolation between unrelated images. **Ghost reduction** softens doubled edges on generated frames. Its strength is saved per profile. XeSS manages its own output and hides this control. With frame-rate priority, NVIDIA VFG can reduce generation quality and, in HDR, the resolution of generated frames when it repeatedly misses deadlines. After sustained headroom it can restore one quality level in the background. If a heavy effect stack misses every generated frame, rate priority can try a smaller multiplier and then retry the target. **Setup → Motion** shows measured output and active limits. DLSS FG, FSR FG, XeSS-FG and NvOFFRUC support up to 2×.
- **Picture controls.** Click **RTX** or **DLSS 5** to toggle the effect. A pink button means it’s selected. Right-click either button to choose its strength and **color mode**. **HDR if available** follows the capture and preview settings. **SDR** uses the SDR version of that effect. Each profile remembers both choices. You can also find them under **Picture → RTX** and **Picture → DLSS 5**. Click the filter to open Sharpening. Press **S** to cycle filters during playback. Each slider also accepts a typed value. Find upscalers under **Picture → Scaling & HDR** and the latency test under **Picture → RTX → More options**.
- **Profiles.** Press **P**, name your setup and click **Create**. Select a profile and click **Load**, or press **1–9** during play. VIce opens with the last profile you loaded or saved. **Save to profile** keeps your edits in the loaded profile. **Manage** has renaming, ordering and options for remembering capture and audio devices.

## During play

- **Refresh the capture card.** If the picture wraps at the edges or HDR looks wrong, click **Refresh card** under the card name on the toolbar or in **F10 → Capture → Video**. Video briefly pauses while VIce reconnects the input and checks HDR again.
- **Protect the game HUD.** Alt-drag around a visible minimap to learn its border. Under **Picture → Finishing**, enable subtitle protection for outlined white captions. Ctrl+Alt-drag sets their search area. Both protections work on SDR and HDR generated frames. F7 pauses or resumes them.
- **Tune the picture per game.** Smart upscale strength adapts to soft edges. With **Picture → Scaling & HDR → Upscaling filter → Linear**, it also reconstructs diagonal edges when enlarging the image. Pick a warm or cool look, or load a 3D `.cube` LUT and adjust its strength. Save the combination to a profile.
- **Grab a moment.** F5 saves a clean, capture-resolution screenshot. Enable **Playback → Clips → Instant replay** and press **F4** to save the last 8 seconds plus the next 2. Both times are adjustable. **F9** opens the rewind buffer at its recorded resolution. Click the timeline to seek, drag the blue In and pink Out handles to trim, then play or save your selection with game audio. With the timeline focused, the arrow keys step through frames and **I** and **O** set the trim points. Choose **360p15** or **720p30**, and **Clean capture** or **Enhanced**. For longer clips, choose **Playback → Clips → Instant replay → 1080p60 or 1080p90**. Choose **Enhanced** to record generated frames. Set up to 120 seconds of rewind, 120 seconds before F4, and 60 seconds after. The default H.264 mode can copy every selected frame directly into an MP4. Clips go to **Videos → VIce Capture**.
- **Use less replay RAM.** Turn on **Playback → Clips → Memory saver** for 1080p60 or 1080p90. It stores a keyframe every half second at a lower bitrate. F9 still shows full-resolution frames and trims to the selected picture. Saving a cut between keyframes can take a little longer. Each profile remembers your choice.
- **Share a save.** Click **Copy image** on a screenshot notification to paste the picture into another app. Click **Open clip** after a recording to play it in your usual video player. Both actions also work in Rewind.
- **Slow a clip down.** In **F9**, trim the moment, choose **Export ½×** or **Export ¼×**, then **Save clip**. NvOFFRUC fills in the motion at the recording’s frame rate. A two-second selection becomes four or eight seconds, with the game audio slowed to match. For a normal-speed highlight, press **F4**.
- **Record your mic separately.** In **F10 → Capture**, select the card for game audio and your PC microphone under **Mic input**. Clips store separate Game and Microphone AAC tracks. Adjust either recording level independently of your speaker volume. The mic starts off and is never played through your speakers.
- **Play late.** **Playback → Sound → Night audio** lifts quiet sounds and softens peaks while keeping the original audio in saved clips.

**Sky and fog debanding** in **Picture** softens visible bands in smooth gradients. Drag the strength slider or enter 0–100. Zero turns it off. Debanding, Smart detail and color looks work with native HDR10 and RTX Video HDR. Choose **Enhanced** replay to include the effect in clips.

**Picture → Scaling & HDR → Upscaling filter** shows one sharpness slider for the selected FSR or NIS model and remembers each model’s value. Close saves pending settings to your loaded profile. Press Esc to discard pending edits. **More options** shows additional controls for the selected section.

**Final sharpening** in **Picture** works alongside NIS, FSR and RTX. AMD CAS adjusts sharpening to local contrast. Luma unsharp lets you adjust strength, radius and the minimum brightness difference to sharpen.

Run **Set up NvOFFRUC.ps1** from the portable folder once to enable slow-motion export on a compatible NVIDIA GPU. For live 2× interpolation with the same runtime, choose **Frame gen → NVIDIA NvOFFRUC (2×)**. Setup fetches the pinned x64 NVEnc runtime package. [NVEnc release](https://github.com/rigaya/NVEnc/releases/tag/9.43)

## HDR on Windows

Enable Windows HDR for the monitor showing VIce. Under **F10 → Picture → Scaling & HDR → HDR preview**, choose **Native HDR** for a PS5 HDR signal, or **RTX Video HDR** to convert SDR on an NVIDIA GPU. For SDR capture with **RTX Video HDR**, select **SDR** for RTX Super Resolution and **HDR if available** for DLSS 5 to add SDR sharpening detail to the converted HDR picture before neural rendering and frame generation. Peak brightness (nits), midtone brightness, contrast and saturation appear when you select **RTX Video HDR**. Drag a slider or type a value, then choose **Save to profile**. These controls apply to VIce’s SDR-to-HDR conversion. The Picture status shows whether HDR output is active. Native HDR keeps captured frames in 10-bit and supports NVIDIA VFG, GPU optical flow and NvOFFRUC. Interpolated frames use an 8-bit PQ working surface. RTX Video Super Resolution can process the 10-bit picture before frame generation. DLSS 5 uses an SDR preview to estimate detail, which VIce blends into the original HDR luminance. Its blend protects bright highlights and keeps the capture’s color. Experimental game-engine frame generators require SDR. XeSS-FG can use RTX Video Super Resolution when its output height matches the capture height. For HDR clips, choose **Playback → Clips → 1080p60 or 1080p90 → Enhanced → Clip color → HDR + SDR**. With an active HDR preview, normal-speed F4 and F9 exports save a 10-bit HEVC HDR video and an H.264 SDR sharing copy. Screenshots and slow-motion exports use SDR.

On the HD60 X, choose **1080p60 P010** for native HDR. On a 2560×1440 monitor, press **F11** for 1440p output and select **Picture → Scaling & HDR → AMD FSR 1** for adjustable sharpening. Picture shows the active input and output sizes. Native HDR and RTX-converted HDR support FSR 1, NVIDIA Image Scaling, Nearest, Linear and Sharp. FSR 1, AMD CAS and Luma unsharp preserve 10-bit precision when sharpening the HDR preview. FSR 3.1.6 uses FSR 1 during native HDR output. The card’s 1440p60 and 1440p30 USB formats are SDR. VIce reads the HD60 X’s HDMI HDR signal and temporarily turns off the card’s SDR tone mapping during native HDR capture. It restores the previous setting when capture closes. For other cards that omit color metadata, choose Native HDR only when the console is sending HDR. [Elgato’s capture modes](https://help.elgato.com/hc/en-us/articles/5293283235469-Elgato-Game-Capture-HD60-X-Supported-Resolutions) · [Elgato’s HDR interface](https://github.com/elgatosf/capture-device-support)

## Read the FPS overlay

Press **O** to show the overlay. Here’s how a 30 FPS game can look on a 60 Hz feed with 3× frame generation.

| Reading | Example | What it counts |
| --- | --- | --- |
| Input (blue) | 60 FPS | Frames received from the card, including repeats |
| Est. game | 30 FPS | Distinct pictures detected before frame generation |
| Output (pink) | 90 FPS | Frames submitted for display, including generated frames |

Older builds label the estimate **Unique FPS**. HDMI carries the finished picture. In a still scene, the game can keep rendering identical frames, so the estimate is most useful during motion.

To watch the running viewer from PowerShell, run `& '.\tools\Watch Gameplay.ps1' -Seconds 30` in the extracted folder. Add `-CsvPath gameplay.csv` to save the detected game FPS, presented originals, generated frames, total output, skipped generation slots, replaced game frames, receive-to-Present p95, effects and app RAM locally. A replaced game frame is a distinct picture that was overtaken by newer input before the renderer could take it. Use `-ViewerId 1234` to select a particular VIce process. The monitor works with the overlay closed. To inspect the picture as well, run `& '.\tools\VIce Window Snapshot.exe' --output-dir '.\snapshots' --frames 3`. It saves timestamped PNGs of the VIce window on your PC.

For supported effects, optional DLSS 5 setup and troubleshooting, see the [quick-start guide](distribution/START-HERE.txt).

## License

VIce Capture’s original code is licensed under the GNU General Public License, version 3 only (`GPL-3.0-only`). Third-party shaders, SDKs and runtimes retain their own licenses. The Windows ZIP includes their notices in the `licenses` folder. [Project license](LICENSE)
