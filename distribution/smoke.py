"""Test the extracted portable release on a named GPU with a synthetic feed."""
import argparse
import json
from hashlib import sha256
import os
from pathlib import Path
import re
import subprocess
import tempfile
from zipfile import ZipFile


def test_docked_controls(base, env, saved_settings):
    import ctypes
    from ctypes import wintypes
    from time import monotonic, sleep

    user = ctypes.windll.user32
    user.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
    user.FindWindowExW.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]

    def wait_for(read, seconds=4):
        deadline = monotonic() + seconds
        while monotonic() < deadline:
            if result := read():
                return result
            sleep(0.03)
        raise RuntimeError("Hidden control did not reach its expected state")

    s = json.loads(saved_settings.read_text(encoding="utf-8"))
    s.update(stats=True, hud_timing=True, hud_pacing=True, hud_compact=True, hud_docked=True,
             show_keybinds=False, window_width=860, window_height=560, framegen=False,
             rtx=False, neural=False, scale="linear", remember_window=False)
    effects = s["profiles"][0]["effects"]
    inputs = dict(device="Test pattern", auto_capture_mode=False, width=640, height=360,
                  fps=30.0, pixel_format=None, audio_input="off", audio_output=None,
                  audio_delay_ms=0, volume=40)
    s["profiles"] = [dict(name="Auto 360p", effects=effects, inputs=inputs, auto_on_input=True),
                     dict(name="Manual 450p", effects=effects, inputs=dict(inputs, width=800, height=450))]
    config = saved_settings.with_name("control-test.json")
    config.write_text(json.dumps(s), encoding="utf-8")
    command = base + ["--config", str(config), "--fps", "30", "--seconds", "8", "--no-vsync"]
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          encoding="utf-8", errors="replace", creationflags=subprocess.CREATE_NO_WINDOW) as p:
        def own_main():
            hwnd = None
            while hwnd := user.FindWindowExW(None, hwnd, "ViceCapture.Main", None):
                owner = wintypes.DWORD()
                user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
                if owner.value == p.pid:
                    return hwnd

        try:
            main = wait_for(own_main)
            footer = wait_for(lambda: user.FindWindowExW(main, None, "ViceCapture.Footer", None))

            def height():
                r = wintypes.RECT()
                return r.bottom if user.GetClientRect(footer, ctypes.byref(r)) else 0

            def key(code, down=True):
                if not user.PostMessageW(main, 0x100 if down else 0x101, code, 0):
                    raise ctypes.WinError()

            compact = wait_for(lambda: h if (h := height()) > 20 else 0)
            key(0x75)
            wait_for(lambda: height() > compact)
            key(0x75, False)
            wait_for(lambda: height() == compact)
            sleep(0.5)
            key(0x77)
            report = wait_for(lambda: next((config.parent / "hitches").glob("hitch-*.txt"), None))
            wait_for(lambda: "Skipped frame-generation slots" in report.read_text(encoding="utf-8"))
            key(0x32)
            output, _ = p.communicate(timeout=20)
        finally:
            if p.poll() is None:
                p.kill()
        if p.returncode or "Input profile · Auto 360p" not in output or "Test pattern: 800×450" not in output:
            raise RuntimeError("Hidden profile switch failed: " + output)
    print("Docked HUD peek, hitch bookmark, auto profile and hotkey capture switch passed", flush=True)


def clip_format(path):
    """Read the H.264 track dimensions and sample timing from the completed MP4."""
    import struct

    def boxes(data):
        pos = 0
        while pos < len(data):
            size, tag = struct.unpack_from(">I4s", data, pos)
            header = 8
            if size == 1:
                size, = struct.unpack_from(">Q", data, pos + 8)
                header = 16
            elif size == 0:
                size = len(data) - pos
            assert header <= size <= len(data) - pos, (tag, size)
            yield tag, data[pos + header:pos + size]
            pos += size

    movie = dict(boxes(path.read_bytes()))[b"moov"]
    for tag, track in boxes(movie):
        if tag != b"trak":
            continue
        media = dict(boxes(dict(boxes(track))[b"mdia"]))
        if media[b"hdlr"][8:12] != b"vide":
            continue
        header = media[b"mdhd"]
        scale = struct.unpack_from(">I", header, 20 if header[0] else 12)[0]
        table = dict(boxes(dict(boxes(media[b"minf"]))[b"stbl"]))
        codec, desc = next(boxes(table[b"stsd"][8:]))
        assert codec == b"avc1"
        size = struct.unpack_from(">HH", desc, 24)
        timing = list(struct.iter_unpack(">II", table[b"stts"][8:]))
        frames = sum(n for n, _ in timing)
        duration = sum(n * dt for n, dt in timing) / scale
        return size, frames / duration, duration
    raise ValueError("No video track")


def test_replay_exports(base, env, root, nvenc=False, fruc=None, rate=60):
    import ctypes
    from ctypes import wintypes
    from time import monotonic, sleep

    user = ctypes.windll.user32
    user.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
    user.FindWindowExW.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user.GetDlgItem.argtypes = [wintypes.HWND, ctypes.c_int]
    user.GetDlgItem.restype = wintypes.HWND
    user.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    user.IsWindowVisible.argtypes = [wintypes.HWND]
    expected_size, expected_fps = ((1920, 1080), rate) if nvenc else ((1280, 720), 30)
    folder = root / (f"nvenc-{rate}-media" if nvenc else "media")
    config = root / "replay.json"
    config.write_text(json.dumps(dict(
        replay_seconds=5, replay_hd=True, replay_effects=True, clip_before=1, clip_after=1,
        replay_nvenc=nvenc, nvenc_fps=rate, nvenc_before=1, nvenc_after=1, nvenc_history=5,
        media_folder=str(folder), deband_strength=100, smart_strength=60, color_look="warm", sharpen="cas",
        protect_subtitles=True, protect_map=True,
        map_sample=dict(rect=[1/16, 3/4, 1/4, 337/360], edges=[230]*32)
    )), encoding="utf-8")
    if fruc:
        env = dict(env, VICE_CAPTURE_FRUC_DIR=str(fruc.resolve(strict=True)))
    args = [*base, "--config", str(config), "--test-pattern-hud", "--seconds", "60" if fruc else "12", "--no-vsync"]
    if nvenc and rate == 90:
        args.append("--test-pattern-audio")
    def wait_for(read, timeout=5):
        until = monotonic() + timeout
        while monotonic() < until:
            if value := read():
                return value
            sleep(.025)
        raise RuntimeError("Hidden replay action timed out")

    with subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          encoding="utf-8", errors="replace", creationflags=subprocess.CREATE_NO_WINDOW) as proc:
        def window(name):
            hwnd = None
            while hwnd := user.FindWindowExW(None, hwnd, name, None):
                pid = wintypes.DWORD()
                user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
                if pid.value == proc.pid:
                    return hwnd
        try:
            def main_window():
                if proc.poll() is not None:
                    output, _ = proc.communicate()
                    raise RuntimeError(f"Replay test exited during startup ({proc.returncode}): {output}")
                return window("ViceCapture.Main")
            main = wait_for(main_window, timeout=12)
            sleep(1.8)
            user.PostMessageW(main, 0x100, 0x74, 0)  # F5, original screenshot
            screenshots = lambda: [p for p in folder.glob("*.bmp") if ".partial." not in p.name]
            wait_for(screenshots)
            def movies():
                return {p for p in folder.glob("*.mp4") if ".partial." not in p.name}
            user.PostMessageW(main, 0x100, 0x73, 0)  # F4, one second on each side
            first = wait_for(movies)
            size, fps, duration = clip_format(next(iter(first)))
            assert size == expected_size and abs(fps - expected_fps) < .1 and abs(duration - 2) < .04
            user.PostMessageW(main, 0x100, 0x78, 0)  # F9, snapshot the running buffer
            rewind = wait_for(lambda: window("VIceCapture.Rewind"))
            assert not user.IsWindowVisible(rewind)
            slider = wait_for(lambda: user.GetDlgItem(rewind, 100))
            user.SendMessageW(slider, 0x405, 1, 1)  # TBM_SETPOS
            user.PostMessageW(rewind, 0x114, 0, slider)  # WM_HSCROLL
            user.PostMessageW(rewind, 0x111, 101, 0)
            wait_for(lambda: len(screenshots()) == 2)
            before = sorted(p.read_bytes() for p in screenshots())
            assert before[0] != before[1]
            user.GetClientRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
            user.GetDpiForWindow.argtypes = [wintypes.HWND]
            rect = wintypes.RECT()
            assert user.GetClientRect(slider, ctypes.byref(rect))
            dpi = max(96, user.GetDpiForWindow(slider))
            margin = 8 * dpi // 96
            span = rect.right - 2 * margin
            y = rect.bottom // 2
            def drag(start, end):
                for msg, frac in [(0x201, start), (0x200, end), (0x202, end)]:
                    user.SendMessageW(slider, msg, 0, y << 16 | (margin + round(span * frac)))
            drag(0, .25)
            drag(1, .5)
            user.PostMessageW(rewind, 0x111, 104, 0)  # Play selection
            sleep(.22)
            user.PostMessageW(rewind, 0x111, 102, 0)
            clip = wait_for(lambda: next(iter(movies() - first), None))
            size, fps, duration = clip_format(clip)
            assert size == expected_size and abs(fps - expected_fps) < .1 and .35 < duration < 1.5, (size, fps, duration)
            if fruc:
                speed = wait_for(lambda: user.GetDlgItem(rewind, 105))
                for selection, factor in ((1, 2), (2, 4)):
                    sleep(.1)
                    assert user.SendMessageW(speed, 0x14E, selection, 0) == selection
                    prior = movies()
                    user.PostMessageW(rewind, 0x111, 102, 0)
                    slow = wait_for(lambda: next(iter(movies() - prior), None), timeout=25)
                    size, fps, seconds = clip_format(slow)
                    assert (size, round(fps)) == (expected_size, expected_fps)
                    assert abs(seconds - duration * factor) < .02, (slow, seconds, duration, factor)
                print(f"F9 half- and quarter-speed NvOFFRUC at {expected_size[1]}p{expected_fps} passed", flush=True)
            user.PostMessageW(rewind, 0x111, 103, 0)
            wait_for(lambda: not window("VIceCapture.Rewind"))
            if fruc:
                user.PostMessageW(main, 0x10, 0, 0)  # Close only the hidden test process
            output, _ = proc.communicate(timeout=20)
            if proc.returncode or "Picture effects unavailable" in output or not re.search(r"originals [1-9][0-9]{2,}", output):
                raise RuntimeError(output)
        finally:
            if proc.poll() is None:
                proc.kill()
    print(f"Hidden F4, {expected_size[1]}p{expected_fps} export, screenshot, trimming and preview passed", flush=True)


def test_package(archive, adapter, nvidia, expected=None, fruc=None):
    if expected is None:
        legacy = archive.with_suffix(".zip.sha256")
        if not legacy.is_file():
            raise ValueError("Pass --zip-sha256 with the ZIP hash printed by package.py or in the release notes")
        expected = legacy.read_text().split()[0]
    if sha256(archive.read_bytes()).hexdigest() != expected.lower():
        raise RuntimeError("Archive checksum mismatch")
    with tempfile.TemporaryDirectory(prefix="vice-release-") as directory:
        root = Path(directory)
        with ZipFile(archive) as z:
            for name in z.namelist():
                if not (root / name).resolve().is_relative_to(root):
                    raise ValueError("Invalid archive path")
            z.extractall(root)
        app = root / "VIce Capture"
        exe = app / "VIce Capture.exe"
        env = {k: v for k, v in os.environ.items() if not k.startswith("VICE_CAPTURE_")}
        env["LOCALAPPDATA"] = str(root / "AppData")
        base = [str(exe), "--render-adapter", adapter, "--background-test", "--test-pattern",
                "--size", "640x360", "--test-output-size", "1280x720", "--no-audio"]
        cases = [
            ("Fresh preview", [], "Frame generation off"),
            ("NIS and optical flow", ["--framegen", "--engine", "optical-flow", "--scale", "nis"], "GPU optical flow"),
            ("FSR 1 and optical flow", ["--framegen", "--engine", "optical-flow", "--scale", "fsr1"], "GPU optical flow"),
            ("FSR temporal and FSR FG", ["--framegen", "--engine", "fsr31", "--scale", "fsr31", "--save"],
             "FSR 3.1.6 temporal upscaling active"),
            ("Profile settings at next launch", [], "FSR 3.1.6 temporal upscaling active"),
            ("Intel XeSS-FG", ["--framegen", "--engine", "xess", "--scale", "linear"], "Intel XeSS-FG"),
        ]
        def run(label, flags, expected, fps=30, seconds=3):
            p = subprocess.run(base + ["--fps", str(fps), "--seconds", str(seconds)] + flags,
                               cwd=archive.parent, env=env, capture_output=True, timeout=90,
                               creationflags=subprocess.CREATE_NO_WINDOW, encoding="utf-8", errors="replace")
            log = p.stdout + p.stderr
            if (p.returncode or expected not in log or "Direct3D: " + adapter not in log
                    or ("--framegen" in flags and not re.search(r"generated [1-9][0-9]*", log))):
                raise RuntimeError(f"{label} failed ({p.returncode}): {log}")
            print(label + " passed", flush=True)
            return log

        for case in cases:
            run(*case)
        if not (root / "AppData/ViceCapture/settings.json").is_file():
            raise RuntimeError("Fresh settings did not persist in the isolated user profile")
        test_docked_controls(base, env, root / "AppData/ViceCapture/settings.json")
        test_replay_exports(base, env, root, fruc=fruc)
        if "nvidia" in adapter.lower():
            test_replay_exports(base, env, root, nvenc=True, fruc=fruc)
            test_replay_exports(base, env, root, nvenc=True, fruc=fruc, rate=90)
        log = run("Capture automatically recovers after an interrupted stream",
                  ["--test-pattern-dropout", "--no-framegen", "--no-rtx", "--scale", "linear",
                   "--stats", "--no-vsync"], "Reopening selected capture and audio devices", seconds=15)
        if (log.count("Test pattern: 640×360") != 2 or
                not re.search(r"Est\. game 1[45][.][\d] FPS", log.rsplit("Test pattern: 640×360", 1)[-1])):
            raise RuntimeError("No resumed moving picture after capture recovery: " + log)
        if "nvidia" in adapter.lower():
            log = run("90 FPS target with variable game cadence", ["--test-pattern-cadence",
                      "--framegen", "--engine", "nvidia", "--target-fps", "90", "--no-vsync",
                      "--scale", "linear"], "No picture change", fps=60, seconds=17)
            samples = [tuple(map(float, row)) for row in re.findall(
                r"Capture ([\d.]+) FPS · Est\. game ([\d.]+) FPS · Output ([\d.]+) FPS", log)]
            for game_rate in (30, 24, 20, 60):
                if not any(abs(feed - 60) < 3 and abs(game - game_rate) < 2 and abs(out - 90) < 5
                           for feed, game, out in samples):
                    raise RuntimeError(f"Missing moving-scene result at {game_rate} game FPS: {log}")
            paths = json.loads((root / "AppData/ViceCapture/settings.json").read_text(encoding="utf-8"))["nvidia_runtimes"]
            if not all(Path(paths[name]) == app / "runtime/nvidia-vfg" for name in ("vfg", "vsr")):
                raise RuntimeError("The package did not select its own Maxine runtime")
            log = run("Bundled 3x NVIDIA VFG and RTX VSR", ["--rtx", "--rtx-height", "720", "--framegen",
                      "--engine", "nvidia", "--fg-multiplier", "3", "--scale", "linear"], "NVIDIA VFG")
            if "RTX 720p" not in log:
                raise RuntimeError(log)
            run("Bundled DLSS FG", ["--no-rtx", "--framegen", "--engine", "dlss"], "NVIDIA DLSS FG")
        if nvidia:
            # Present real, separately supplied libraries in a disposable standard install layout.
            # Junctions avoid copying models and are removed with this private test directory.
            import _winapi
            install = root / "Program Files/NVIDIA Corporation"
            install.mkdir(parents=True)
            for src, name in zip(nvidia, ["NVIDIA Video Effects", "DLSS", "DLSS SDK"], strict=True):
                _winapi.CreateJunction(str(src.resolve(strict=True)), str(install / name))
            env["ProgramW6432"] = str(install.parent)
            env["LOCALAPPDATA"] = str(root / "NvidiaProfile")
            log = run("First-launch installed NVIDIA discovery", ["--save"], "NVIDIA runtime scan")
            settings = root / "NvidiaProfile/ViceCapture/settings.json"
            saved = json.loads(settings.read_text(encoding="utf-8"))
            if not all(saved["nvidia_runtimes"].get(key) for key in ("vfg", "vsr", "dlss_fg", "neural")):
                raise RuntimeError("Incomplete NVIDIA discovery: " + log)
            saved.update(neural=True, neural_height=720, neural_strength=50)
            settings.write_text(json.dumps(saved), encoding="utf-8")
            log=run("Own Maxine, RTX VSR and neural runtime", ["--rtx", "--rtx-height","720","--framegen","--engine","nvidia","--fg-multiplier","3"], "NVIDIA VFG")
            if "NVIDIA runtime scan" in log or "DLSS 5 ·" not in log or "RTX 720p" not in log or "unavailable" in log:
                raise RuntimeError(log)
            # Simulate the v0.1.0 negative cache and a completed per-user Remix setup.
            managed = settings.parent / "runtime/neural-rendering/remix-1.6.1"
            managed.parent.mkdir(parents=True)
            _winapi.CreateJunction(str(nvidia[2].resolve(strict=True)), str(managed))
            saved["nvidia_runtimes"] = {}
            settings.write_text(json.dumps(saved), encoding="utf-8")
            log = run("Upgrade with managed DLSS 5 and bundled DLSS FG",
                      ["--no-rtx", "--framegen", "--engine", "dlss", "--save"], "NVIDIA DLSS FG")
            paths = json.loads(settings.read_text(encoding="utf-8"))["nvidia_runtimes"]
            if (Path(paths["neural"]) != managed or Path(paths["dlss_fg"]) != app / "runtime/framegen"
                    or "DLSS 5 · 360p · 50% blend" not in log or "unavailable" in log):
                raise RuntimeError(log)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--adapter", required=True)
    parser.add_argument("--zip-sha256", help="expected ZIP hash from packaging or the release notes")
    parser.add_argument("--nvidia", type=Path, nargs=3, metavar=("MAXINE", "DLSS_FG", "DLSS_NR"),
                        help="also verify first-run discovery with three installed model directories")
    parser.add_argument("--fruc", type=Path, help="verify F9 slow-motion exports using this installed NvOFFRUC folder")
    args = parser.parse_args()
    test_package(args.zip.resolve(), args.adapter, args.nvidia, args.zip_sha256, args.fruc)
