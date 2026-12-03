"""Measure the new playback features with a hidden 30 FPS synthetic game on a 60 Hz feed."""
import argparse
import csv
import json
import math
import re
import threading
import time
from ctypes import windll, byref, c_size_t, Structure, sizeof
from ctypes import wintypes
from pathlib import Path
from statistics import median
import subprocess

def run_viewer(command, media, mark, warmup=4):
    class Memory(Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
            (key, c_size_t) for key in ("peak", "working", "pqpeak", "pq", "nppeak", "np", "page", "pagepeak")]
    user = windll.user32
    user.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
    user.FindWindowExW.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, wintypes.LPDWORD]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    log = []
    moving = threading.Event()
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8",
                          errors="replace", creationflags=subprocess.CREATE_NO_WINDOW) as p:
        def collect():
            for line in p.stdout:
                log.append(line)
                sample = re.search(r"Output ([\d.]+) FPS", line)
                if sample and float(sample[1]) >= 1:
                    moving.set()
        reader = threading.Thread(target=collect, daemon=True)
        reader.start()
        if mark:
            if not moving.wait(25):
                p.kill()
                raise RuntimeError("No moving preview: " + "".join(log))
            time.sleep(warmup)
            hwnd = None
            while hwnd := user.FindWindowExW(None, hwnd, "ViceCapture.Main", None):
                pid = wintypes.DWORD()
                user.GetWindowThreadProcessId(hwnd, byref(pid))
                if pid.value == p.pid:
                    if not user.PostMessageW(hwnd, 0x100, 0x73, 0):
                        raise RuntimeError("F4 failed")
                    break
            else:
                raise RuntimeError("Missing hidden window")
        peak = 0
        until = time.monotonic() + 120
        while p.poll() is None:
            mem = Memory()
            mem.cb = sizeof(mem)
            if windll.psapi.GetProcessMemoryInfo(wintypes.HANDLE(int(p._handle)), byref(mem), sizeof(mem)):
                peak = max(peak, mem.peak)
            if time.monotonic() > until:
                p.kill()
                raise RuntimeError("Viewer timeout")
            time.sleep(.15)
        reader.join()
        return p.returncode, "".join(log), round(peak / 2**20, 1)

def measure(args):
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    config = json.loads(args.config.read_text(encoding="utf-8-sig")) if args.config else {}
    config.update(profiles=[], preferred_profile=None, auto_reconnect=False, stats=True,
                  hud_timing=True, hud_cpu=False, hud_gpu=False, hud_memory=False,
                  smart_strength=0,deband_strength=0,color_look="original",protect_map=False,
                  protect_subtitles=False,replay_seconds=0)
    # The synthetic map has a white perimeter against black on all 32 border probes.
    hud = dict(protect_map=True, protect_subtitles=True,
               map_sample=dict(rect=[1/16, 3/4, 1/4, 15/16], edges=[230]*32))
    smart = dict(smart_strength=65)
    grade = dict(color_look="cool",color_strength=75)
    replay = dict(replay_seconds=10)
    cases = dict(direct=dict(framegen=False,neural=False,rtx=False,scale="linear"),
                 baseline={}, hud=hud, smart=smart, look=grade, rewind=replay,
                 combined={**hud,**smart,**grade,**replay})
    if args.replay:
        cases = dict(baseline={}, clean360=dict(replay_seconds=10),
                     clean720=dict(replay_seconds=10,replay_hd=True),
                     enhanced720=dict(replay_seconds=10,replay_hd=True,replay_effects=True),
                     export720=dict(replay_seconds=10,replay_hd=True,replay_effects=True))
    if args.nvidia_features:
        config.update(neural=True, neural_height=1080, neural_strength=50,
                      quality="low", sharpen="off", replay_nvenc=False)
        nvenc = dict(replay_seconds=5,replay_nvenc=True,replay_effects=True,nvenc_history=60,
                     nvenc_before=args.pre_roll,nvenc_after=2)
        cases = dict(vfg60=dict(fg_multiplier=2),fruc60=dict(fg_multiplier=2,engine="nvoffruc"),
                     baseline={},cas=dict(sharpen="cas",sharpen_strength=65),
                     luma=dict(sharpen="luma",sharpen_strength=65),
                     nvenc=nvenc, nvenc90=dict(**nvenc,nvenc_fps=90), deband50=dict(**nvenc,deband_strength=50),
                     deband100=dict(**nvenc,deband_strength=100),
                     deband_cas=dict(**nvenc,deband_strength=100,sharpen="cas",sharpen_strength=65),
                     nvenc_cas=dict(**nvenc,sharpen="cas",sharpen_strength=65),
                     nvenc_luma=dict(**nvenc,sharpen="luma",sharpen_strength=65))
    if args.frame_modes:
        # Keep the generator as the variable for VFG. Exercise other scaling paths
        # with engines that can consume them, including SDK-owned presentation.
        cases = {f"fixed-{n}x": dict(fg_multiplier=n, scale="fsr1") for n in range(2, 9)}
        cases.update({f"target-{fps}": dict(target_fps=str(fps), scale="fsr1") for fps in (60, 90, 120)})
        cases.update({
            "original": dict(framegen=False, scale="nearest"),
            "auto": dict(engine="auto", target_fps="90", scale="linear"),
            "optical-flow": dict(engine="optical-flow", target_fps="90", scale="sharp"),
            "nvoffruc": dict(engine="nvoffruc", target_fps="60", scale="nis"),
            "dlss": dict(engine="dlss", target_fps="60", scale="fsr1"),
            "fsr31": dict(engine="fsr31", target_fps="60", scale="fsr31"),
            "xess": dict(engine="xess", target_fps="60", scale="linear"),
        })
    if args.case:
        cases = {key: cases[key] for key in args.case}
    results = []
    for n in range(args.repeats):
        for key in list(cases)[::1 if n%2==0 else -1]:
            case = config.copy()
            case.update(framegen=True,engine="nvidia",fg_multiplier=3,target_fps="fixed",
                        cadence="deduplicate",scale="nis")
            case.update(cases[key])
            media = out / f'media-{key}-{n+1}'
            case.update(media_folder=str(media), clip_before=3, clip_after=2)
            name = f"{key}-{n+1}"
            conf = out / f"{name}.json"
            conf.write_text(json.dumps(case),encoding="utf-8")
            entries = out / f"{name}.csv"
            cmd = [str(args.exe.resolve()), "--config", str(conf), "--background-test",
                   "--test-pattern","--test-pattern-hud","--test-pattern-repeat","2",
                   "--size",args.size,"--test-output-size",args.output_size or args.size,"--fps","60",
                   "--render-adapter",args.adapter,"--no-vsync","--no-audio","--seconds",
                   str(args.seconds),"--timing-csv",str(entries)]
            if args.continuous:
                cmd.remove("--test-pattern-hud")
            if args.dual_audio:
                cmd.append("--test-pattern-audio")
            if args.fog:
                cmd.append("--test-pattern-fog")
            before = set(media.glob("*.mp4"))
            recording = case.get("replay_nvenc", False) and case.get("replay_seconds", 0) > 0
            mark = key == "export720" or recording
            code, log, peak = run_viewer(cmd, media, mark, args.pre_roll+1 if case.get("replay_nvenc") else 4)
            (out / f"{name}.log").write_text(log,encoding="utf-8")
            if code or args.adapter not in log or any(t in log for t in ["unavailable","interrupted","Capture format error"]):
                raise RuntimeError(log)
            if mark and not any(".partial." not in p.name for p in set(media.glob("*.mp4"))-before):
                raise RuntimeError("F4 did not finalize an MP4")
            gpu=re.search(r"GPU replay samples · (\d+) original · (\d+) generated",log)
            if case.get("replay_hd") and case.get("replay_seconds", 0) > 0 and not recording and (not gpu or sum(map(int,gpu.groups())) < (args.seconds-2)*25):
                raise RuntimeError("720p30 replay did not keep pace: "+log)
            encoded=re.search(r"NVENC replay · (\d+) encoded · (\d+) queue drops",log)
            if recording and (not encoded or not int(encoded[1])):
                raise RuntimeError("No hardware-encoded replay samples: "+log)
            with entries.open(encoding="utf-8") as f:
                rows=[r for r in csv.DictReader(f) if float(r["present_return_ms"])>=2000]
            times=[float(r["present_return_ms"]) for r in rows]
            latency=sorted(float(r["receive_to_present_ms"]) for r in rows if r["kind"]=="original")
            if len(rows) < 2 or not latency or times[-1] <= times[0]:
                raise RuntimeError(f"{name}: insufficient presentation timing samples")
            # XeSS can submit both an anchor and a midpoint in a single SDK call.
            span = (times[-1] - times[0]) / 1000
            sdk_frames = sum(int(r.get("additional_sdk_presents") or 0) for r in rows[1:])
            generated = sum(r["kind"] == "generated" for r in rows[1:]) + sdk_frames
            if args.frame_modes and bool(case["framegen"]) != bool(generated):
                raise RuntimeError(f"{name}: unexpected generated frame count {generated}")
            result=dict(case=key,run=n+1,output_fps=(len(rows)-1+sdk_frames)/span,generated_fps=generated/span,
                        p50_ms=median(latency),p95_ms=latency[math.ceil(len(latency)*.95)-1],
                        encoded=int(encoded[1]) if encoded else None, queue_drops=int(encoded[2]) if encoded else None,
                        presentations=len(rows)+sum(int(r.get("additional_sdk_presents") or 0) for r in rows),
                        originals=len(latency),peak_working_mib=peak,
                        replay_samples=[int(x) for x in gpu.groups()] if gpu else [])
            results.append(result)
            (out/"summary.json").write_text(json.dumps(results,indent=2),encoding="utf-8")
            print(name,*(f"{result[k]:.2f}" for k in ("output_fps","p50_ms","p95_ms")),flush=True)

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--exe",type=Path,required=True)
    p.add_argument("--adapter",required=True)
    p.add_argument("--config",type=Path,help="Baseline settings and optional model directories")
    p.add_argument("--output",type=Path,required=True)
    p.add_argument("--seconds",type=int,default=12)
    p.add_argument("--continuous", action="store_true", help="Use a continuously moving scene without menu cuts")
    p.add_argument("--dual-audio", action="store_true", help="Record separate synthetic game and mic tracks")
    p.add_argument("--fog", action="store_true", help="Include a banded sky behind the moving HUD scene")
    p.add_argument("--size", default="2560x1440", help="Synthetic capture dimensions")
    p.add_argument("--output-size", help="Preview dimensions; defaults to the capture size")
    group = p.add_mutually_exclusive_group()
    group.add_argument("--frame-modes", action="store_true", help="Exercise fixed 2–8×, Target 60/90/120 and each frame-generation engine")
    group.add_argument("--replay", action="store_true",help="Compare replay quality, enhanced recording and F4 export")
    group.add_argument("--nvidia-features",action="store_true",help="Measure NvOFFRUC, VFG, sharpening and 1080p60 NVENC")
    p.add_argument("--pre-roll",type=int,default=3,help="Seconds before F4 for NVENC benchmark")
    p.add_argument("--case", action="append", help="Run only this named benchmark case (repeatable)")
    p.add_argument("--repeats",type=int,default=2)
    measure(p.parse_args())
