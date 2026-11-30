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

def run_viewer(command, media, mark):
    class Memory(Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
            (key, c_size_t) for key in ("peak", "working", "pqpeak", "pq", "nppeak", "np", "page", "pagepeak")]
    user = windll.user32
    user.FindWindowExW.argtypes = [wintypes.HWND, wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR]
    user.FindWindowExW.restype = wintypes.HWND
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, wintypes.LPDWORD]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    log = []
    stable = threading.Event()
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8",
                          errors="replace", creationflags=subprocess.CREATE_NO_WINDOW) as p:
        def collect():
            for line in p.stdout:
                log.append(line)
                if re.search(r"Output (?:8[5-9]|9[0-9])\.", line):
                    stable.set()
        reader = threading.Thread(target=collect, daemon=True)
        reader.start()
        if mark:
            if not stable.wait(25):
                p.kill()
                raise RuntimeError("No steady 90 FPS preview: " + "".join(log))
            time.sleep(4)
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
                  smart_strength=0,color_look="original",protect_map=False,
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
                   "--size","2560x1440","--test-output-size","2560x1440","--fps","60",
                   "--render-adapter",args.adapter,"--no-vsync","--no-audio","--seconds",
                   str(args.seconds),"--timing-csv",str(entries)]
            before = set(media.glob("*.mp4"))
            code, log, peak = run_viewer(cmd, media, key=="export720")
            (out / f"{name}.log").write_text(log,encoding="utf-8")
            if code or args.adapter not in log or any(t in log for t in ["unavailable","interrupted","Capture format error"]):
                raise RuntimeError(log)
            if key=="export720" and not any(".partial." not in p.name for p in set(media.glob("*.mp4"))-before):
                raise RuntimeError("F4 did not finalize an MP4")
            gpu=re.search(r"GPU replay samples · (\d+) original · (\d+) generated",log)
            if case.get("replay_hd") and (not gpu or sum(map(int,gpu.groups())) < (args.seconds-2)*25):
                raise RuntimeError("720p30 replay did not keep pace: "+log)
            with entries.open(encoding="utf-8") as f:
                rows=[r for r in csv.DictReader(f) if float(r["present_return_ms"])>=2000]
            times=[float(r["present_return_ms"]) for r in rows]
            latency=sorted(float(r["receive_to_present_ms"]) for r in rows if r["kind"]=="original")
            result=dict(case=key,run=n+1,output_fps=(len(rows)-1)*1000/(times[-1]-times[0]),
                        p50_ms=median(latency),p95_ms=latency[math.ceil(len(latency)*.95)-1],
                        presentations=len(rows),originals=len(latency),peak_working_mib=peak,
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
    p.add_argument("--replay", action="store_true",help="Compare replay quality, enhanced recording and F4 export")
    p.add_argument("--repeats",type=int,default=2)
    measure(p.parse_args())
