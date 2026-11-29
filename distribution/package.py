"""Build a portable Windows x64 release from an explicit manifest.

First run python effects/build.py and python effects/build.py --portable to prepare both bridges and notices.
Requirements: Python 3.11+, Rust MSVC and the Windows SDK.
Upload the ZIP to GitHub and paste the printed SHA-256 block at the bottom of the release notes.
"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target/distribution"
TRIPLE = "x86_64-pc-windows-msvc"
VENDORS = {
    "amd_fidelityfx_framegeneration_dx12.dll": "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6",
    "amd_fidelityfx_loader_dx12.dll": "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb",
    "amd_fidelityfx_upscaler_dx12.dll": "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace",
    "libxell.dll": "d2030dcd694fda8f2ec7e044b13e6db8f0b56d4ba9113a5efad334e3f3ded8c7",
    "libxess_fg.dll": "ec5e0c65e075570c6ede72618bb666d0be0c2e10b2ea9762c0fe8cb8e375ab27",
}


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def build():
    env = os.environ.copy()
    paths = [(ROOT, "vice-capture"), (Path.home(), "builder")]
    for var in ("CARGO_HOME", "RUSTUP_HOME"):
        if var in env:
            paths.append((Path(env[var]).resolve(), var.lower()))
    flags = [f"--remap-path-prefix={path}={label}" for path, label in paths]
    flags += ["-Ctarget-feature=+crt-static", "-Clink-arg=/PDBALTPATH:%_PDB%"]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    subprocess.run(["cargo", "build", "--target", TRIPLE, "--target-dir",
                    str(OUT / "build"), "--release", "--locked", "-j", "2"],
                   cwd=ROOT, env=env, check=True)
    return OUT / "build" / TRIPLE / "release/VIceCapture.exe"


def rust_notices():
    metadata = json.loads(command("cargo", "metadata", "--locked", "--offline",
                                  "--format-version", "1", "--filter-platform", TRIPLE))
    parts = []
    for crate in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        if not crate["source"]:
            continue
        directory = Path(crate["manifest_path"]).parent
        notices = sorted(p for p in directory.iterdir() if p.is_file() and
                         p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")))
        if not notices:
            raise RuntimeError(f"Missing license for {crate['name']} {crate['version']}")
        parts.append(f"{crate['name']} {crate['version']} ({crate['license']})")
        for notice in notices:
            parts.extend([notice.name, notice.read_text(encoding="utf-8-sig")])
    return "\n\n".join(parts).encode("utf-8")


def checksum_footer(archive):
    with ZipFile(archive) as z, z.open("VIce Capture/VIce Capture.exe") as exe:
        exe_hash = hashlib.file_digest(exe, "sha256").hexdigest()
    with archive.open("rb") as stream:
        zip_hash = hashlib.file_digest(stream, "sha256").hexdigest()
    return (f"## SHA-256\n\n```text\n{exe_hash}  VIce Capture.exe\n"
            f"{zip_hash}  {archive.name}\n```")


def package():
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    OUT.mkdir(parents=True, exist_ok=True)
    archive = OUT / f"VIce-Capture-v{version}-windows-x64.zip"
    runtime = ROOT / "runtime/framegen"
    notices = ROOT / "target/effects-build/licenses"
    rust_docs = Path(command("rustc", "--print", "sysroot")) / "share/doc/rust"
    files = {
        "VIce Capture.exe": build(),
        "START-HERE.txt": ROOT / "distribution/START-HERE.txt",
        "runtime/framegen/VIceEffectsPortable.dll": runtime / "VIceEffectsPortable.dll",
        "runtime/framegen/VIceEffects4.dll": runtime / "VIceEffects4.dll",
        "licenses/NVIDIA-RTX-SDK.txt": notices / "ngx/LICENSE.txt",
        "licenses/FSR1.txt": ROOT / "third_party/fsr1/license.txt",
        "licenses/NIS.txt": ROOT / "third_party/nis/licence.txt",
        "licenses/AMD-FidelityFX.md": notices / "amd/license.md",
        "licenses/AMD-third-party.md": notices / "amd/3rdpartynotice.md",
        "licenses/Intel-XeSS.txt": notices / "intel/LICENSE.txt",
        "licenses/Intel-third-party.txt": notices / "intel/third-party-programs.txt",
        "licenses/Rust-library.html": rust_docs / "COPYRIGHT-library.html",
        "licenses/Rust-crates.txt": rust_notices(),
    }
    for filename, expected in VENDORS.items():
        data = (runtime / filename).read_bytes()
        if hashlib.sha256(data).hexdigest() != expected:
            raise RuntimeError(f"Unexpected vendor binary: {filename}")
        files["runtime/framegen/" + filename] = data

    # Check embedded diagnostics and debug paths as well as archive entry names.
    paths = [str(ROOT), str(Path.home())]
    markers = [s.lower().encode(encoding) for path in paths
               for s in (path, path.replace("\\", "/"))
               for encoding in ("utf-8", "utf-16-le")]
    with tempfile.TemporaryDirectory(dir=OUT) as tmp:
        staged = Path(tmp) / archive.name
        with ZipFile(staged, "w", ZIP_DEFLATED, compresslevel=6) as z:
            for name, value in sorted(files.items()):
                data = value if isinstance(value, bytes) else value.read_bytes()
                if any(marker in data.lower() for marker in markers):
                    raise RuntimeError(f"Local build path in {name}")
                z.writestr("VIce Capture/" + name, data)
        with ZipFile(staged) as z:
            if z.testzip() or set(z.namelist()) != {"VIce Capture/" + n for n in files}:
                raise RuntimeError("Release archive failed verification")
        staged.replace(archive)
    print(f"{archive.name}  {archive.stat().st_size:,} bytes\n")
    print(checksum_footer(archive))


if __name__ == "__main__":
    package()
