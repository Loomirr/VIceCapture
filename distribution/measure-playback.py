"""Measure the new playback features with a hidden 30 FPS synthetic game on a 60 Hz feed."""
import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median
import subprocess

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
    results = []
    for n in range(args.repeats):
        for key in list(cases)[::1 if n%2==0 else -1]:
            case = config.copy()
            case.update(framegen=True,engine="nvidia",fg_multiplier=3,target_fps="fixed",
                        cadence="deduplicate",scale="nis")
            case.update(cases[key])
            name = f"{key}-{n+1}"
            conf = out / f"{name}.json"
            conf.write_text(json.dumps(case),encoding="utf-8")
            entries = out / f"{name}.csv"
            cmd = [str(args.exe.resolve()), "--config", str(conf), "--background-test",
                   "--test-pattern","--test-pattern-hud","--test-pattern-repeat","2",
                   "--size","2560x1440","--test-output-size","2560x1440","--fps","60",
                   "--render-adapter",args.adapter,"--no-vsync","--no-audio","--seconds",
                   str(args.seconds),"--timing-csv",str(entries)]
            p = subprocess.run(cmd,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,
                               encoding="utf-8",errors="replace",timeout=150,
                               creationflags=subprocess.CREATE_NO_WINDOW)
            (out / f"{name}.log").write_text(p.stdout,encoding="utf-8")
            if p.returncode or args.adapter not in p.stdout or any(
                    t in p.stdout for t in ["unavailable","interrupted","Capture format error"]):
                raise RuntimeError(p.stdout)
            with entries.open(encoding="utf-8") as f:
                rows=[r for r in csv.DictReader(f) if float(r["present_return_ms"])>=2000]
            times=[float(r["present_return_ms"]) for r in rows]
            latency=sorted(float(r["receive_to_present_ms"]) for r in rows if r["kind"]=="original")
            result=dict(case=key,run=n+1,output_fps=(len(rows)-1)*1000/(times[-1]-times[0]),
                        p50_ms=median(latency),p95_ms=latency[math.ceil(len(latency)*.95)-1],
                        presentations=len(rows),originals=len(latency))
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
    p.add_argument("--repeats",type=int,default=2)
    measure(p.parse_args())
