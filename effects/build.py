"""Build the optional Windows x64 effects DLL and install official runtimes locally."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
target = root / "target" / "effects-build"
sdk = target / "sdk"
runtime = root / "runtime" / "framegen"
sources = {
    "ngx": ("NVIDIA/DLSS", "9981c6350dc58c0ce21f024fd65e31e851c31689"),
    "amd": ("GPUOpen-LibrariesAndSDKs/FidelityFX-SDK", "7539ae8b6568ad29ed78a753404351daf3b5cca7"),
    "intel": ("intel/xess", "de0fb9c1c510661c571164e1418ceca8101dab69"),
}


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def fetch(name, existing):
    repo, rev = sources[name]
    checkout = existing or target / (name + "-git")
    if not (checkout / ".git").exists():
        run("git", "init", "--quiet", checkout)
        run("git", "-C", checkout, "remote", "add", "origin", "https://github.com/" + repo + ".git")
        run("git", "-C", checkout, "config", "remote.origin.promisor", "true")
    git = ["git", "-C", checkout]
    if subprocess.run([*git, "cat-file", "-e", rev+"^{commit}"], stderr=subprocess.DEVNULL).returncode:
        run(*git, "fetch", "--depth=1", "--filter=blob:none", "origin", rev)

    def materialize(source, dest):
        # The pinned Git tree names both headers and binaries by content hash.
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as temp:
            tmp = Path(temp.name)
        try:
            with tmp.open("wb") as f:
                run(*git, "show", rev + ":" + source, stdout=f)
            if tmp.stat().st_size < 1024 and tmp.read_bytes().startswith(b"version https://git-lfs.github.com"):
                pointer = tmp.read_bytes()
                with tmp.open("wb") as f:
                    run(*git, "lfs", "smudge", source, input=pointer, stdout=f)
            if dest.suffix.lower() == ".dll":
                with tmp.open("rb") as f:
                    if f.read(2) != b"MZ":
                        raise RuntimeError(f"Missing runtime binary for {source}")
            tmp.replace(dest)
        finally:
            tmp.unlink(missing_ok=True)

    directory = {"ngx":"include", "amd":"Kits/FidelityFX", "intel":"inc"}[name]
    paths = run(*git, "ls-tree", "-r", "--name-only", rev, "--", directory,
                stdout=subprocess.PIPE, text=True).stdout.splitlines()
    for path in paths:
        if name == "amd" and not any(path.startswith(directory+"/"+part) for part in
                ("api/include/", "framegeneration/include/", "upscalers/include/")):
            continue
        if path.endswith(".h"):
            materialize(path, sdk / name / (path.removeprefix(directory+"/") if name=="amd" else path))
    binaries = {"ngx":["lib/Windows_x86_64/rel/nvngx_dlssg.dll"],
                "amd":["Kits/FidelityFX/signedbin/amd_fidelityfx_"+s+"_dx12.dll" for s in ("loader","framegeneration","upscaler")],
                "intel":["bin/libxess_fg.dll", "bin/libxell.dll"]}[name]
    for path in binaries:
        materialize(path, runtime / Path(path).name)
    if name == "ngx":
        materialize("lib/Windows_x86_64/x64/nvsdk_ngx_s.lib", sdk / "ngx/lib/nvsdk_ngx_s.lib")
    notices = {"ngx": ["LICENSE.txt"], "amd": ["Kits/FidelityFX/docs/license.md", "3rdpartynotice.md"],
               "intel": ["LICENSE.txt", "third-party-programs.txt"]}
    for path in notices.get(name, []):
        materialize(path, target / "licenses" / name / Path(path).name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="use previously fetched SDKs and runtimes")
    parser.add_argument("--portable", action="store_true", help="build the AMD/Intel release bridge without NGX")
    for vendor in sources:
        parser.add_argument("--"+vendor+"-checkout", type=Path)
    args = parser.parse_args()
    target.mkdir(parents=True, exist_ok=True)
    runtime.mkdir(parents=True, exist_ok=True)
    if not args.offline:
        for vendor in (("amd", "intel") if args.portable else sources):
            fetch(vendor, getattr(args,vendor+"_checkout"))
    cmake = shutil.which("cmake")
    if not cmake:
        vswhere = Path(os.environ["ProgramFiles(x86)"])/"Microsoft Visual Studio/Installer/vswhere.exe"
        cmake = run(vswhere, "-latest", "-products", "*", "-find",
                    r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe",
                    stdout=subprocess.PIPE,text=True).stdout.strip()
    if not cmake:
        raise SystemExit("Install CMake and the Visual Studio C++ build tools.")
    build = target / ("portable-build" if args.portable else "build")
    run(cmake, "-S", root/"effects", "-B", build, "-A", "x64", "-DSDK_ROOT="+str(sdk),
        "-DVICE_WITH_NGX="+("OFF" if args.portable else "ON"))
    run(cmake, "--build", build, "--config", "Release")
    library = "VIceEffectsPortable.dll" if args.portable else "VIceEffects4.dll"
    shutil.copy2(build / "Release" / library, runtime / library)
