<p align="center"><img src="assets/VIceCapture.png" width="340" alt="VIce Capture"></p>

# VIce Capture

VIce Capture is a low-latency Windows app for playing console games through a capture card. It includes HDMI audio, optional GPU upscaling and frame generation. I test it with an Elgato HD60 X and an RTX 5070 Ti.

## Start playing

1. Download the Windows x64 ZIP and extract the whole folder. [GitHub releases](https://github.com/Loomirr/VIceCapture/releases/latest)
2. Open **VIce Capture.exe**. Press **F10 → Capture**, choose your card and audio devices, then select **Apply & save**.
3. Press **F11** for fullscreen. Hold **C** to compare the original picture with your effects.

## Read the FPS overlay

Press **O** to show the overlay. Here’s how a 30 FPS game can look on a 60 Hz feed with 3× frame generation.

| Reading | Example | What it counts |
| --- | --- | --- |
| Input (blue) | 60 FPS | Frames received from the card, including repeats |
| Est. game | 30 FPS | Distinct pictures detected before frame generation |
| Output (pink) | 90 FPS | Frames submitted for display, including generated frames |

Older builds label the estimate **Unique FPS**. HDMI carries the finished picture. In a still scene, the game can keep rendering identical frames, so the estimate is most useful during motion.

For supported effects, optional DLSS 5 setup and troubleshooting, see the [quick-start guide](distribution/START-HERE.txt).
