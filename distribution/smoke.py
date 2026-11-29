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


def test_package(archive, adapter, nvidia, expected=None):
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
                "--test-pattern-repeat", "1", "--size", "640x360", "--fps", "30",
                "--test-output-size", "1280x720", "--no-audio", "--seconds", "3"]
        cases = [
            ("Fresh preview", [], "Frame generation off"),
            ("NIS and optical flow", ["--framegen", "--engine", "optical-flow", "--scale", "nis"], "GPU optical flow"),
            ("FSR 1 and optical flow", ["--framegen", "--engine", "optical-flow", "--scale", "fsr1"], "GPU optical flow"),
            ("FSR temporal and FSR FG", ["--framegen", "--engine", "fsr31", "--scale", "fsr31", "--save"],
             "FSR 3.1.6 temporal upscaling active"),
            ("Profile settings at next launch", [], "FSR 3.1.6 temporal upscaling active"),
            ("Intel XeSS-FG", ["--framegen", "--engine", "xess", "--scale", "linear"], "Intel XeSS-FG"),
        ]
        def run(label, flags, expected):
            p = subprocess.run(base + flags, cwd=archive.parent, env=env, capture_output=True, timeout=90,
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
        if "nvidia" in adapter.lower():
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
    args = parser.parse_args()
    test_package(args.zip.resolve(), args.adapter, args.nvidia, args.zip_sha256)
