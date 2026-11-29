use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Runtimes {
    pub vfg: Option<PathBuf>,
    pub vsr: Option<PathBuf>,
    pub dlss_fg: Option<PathBuf>,
    pub neural: Option<PathBuf>,
}

const VFG: &[&str] = &[
    "NVVideoEffects.dll",
    "NVCVImage.dll",
    "nvVFXVideoFrameGeneration.dll",
];
const VSR: &[&str] = &[
    "NVVideoEffects.dll",
    "NVCVImage.dll",
    "nvVFXVideoSuperRes.dll",
    "nvngx_vsr.dll",
];
const FG: &[&str] = &["nvngx_dlssg.dll"];
const NEURAL: &[&str] = &["nvngx_dlssnr.dll"];

fn complete(dir: &Path, names: &[&str]) -> bool {
    names.iter().all(|name| dir.join(name).is_file())
}

impl Runtimes {
    pub fn stale(&self) -> bool {
        [
            (&self.vfg, VFG),
            (&self.vsr, VSR),
            (&self.dlss_fg, FG),
            (&self.neural, NEURAL),
        ]
        .into_iter()
        .any(|(p, files)| p.as_ref().is_some_and(|dir| !complete(dir, files)))
    }
    pub fn summary(&self) -> String {
        let names = [
            ("VFG", &self.vfg),
            ("VSR", &self.vsr),
            ("DLSS FG", &self.dlss_fg),
            ("DLSS 5", &self.neural),
        ]
        .into_iter()
        .filter_map(|(name, path)| path.as_ref().map(|_| name))
        .collect::<Vec<_>>();
        if names.is_empty() {
            "No compatible runtime files found".into()
        } else {
            format!("Found {}", names.join(" · "))
        }
    }
}

fn probe(roots: Vec<PathBuf>) -> Runtimes {
    let mut result = Runtimes::default();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for sub in [
            "",
            "bin",
            "bin/x64",
            "bin/Windows_x86_64",
            "lib/Windows_x86_64/rel",
        ] {
            let dir = if sub.is_empty() {
                root.clone()
            } else {
                root.join(sub)
            };
            if !dir.is_dir() {
                continue;
            }
            for (dest, files) in [
                (&mut result.vfg, VFG),
                (&mut result.vsr, VSR),
                (&mut result.dlss_fg, FG),
                (&mut result.neural, NEURAL),
            ] {
                if dest.is_none() && complete(&dir, files) {
                    *dest = Some(dir.clone());
                }
            }
        }
    }
    result
}

pub fn scan(exe: &Path, settings: &crate::config::Settings) -> Runtimes {
    let mut roots = Vec::new();
    let runtime = exe.parent().unwrap_or(exe).join("runtime");
    roots.extend([
        runtime.join("nvidia-vfg"),
        runtime.join("framegen"),
        runtime.join("neural-rendering"),
    ]);
    for p in [
        &settings.sdk_dir,
        &settings.rtx_sdk_dir,
        &settings.neural_runtime_dir,
        &settings.dlss_fg_runtime_dir,
    ]
    .into_iter()
    .flatten()
    {
        if p.is_absolute() {
            roots.push(p.clone());
        }
    }
    for key in [
        "VICE_CAPTURE_NVIDIA_SDK",
        "VICE_CAPTURE_NR_DIR",
        "NV_VIDEO_EFFECTS_PATH",
    ] {
        if let Some(p) = env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            roots.push(p);
        }
    }
    if let Some(program_files) = env::var_os("ProgramW6432").or_else(|| env::var_os("ProgramFiles"))
    {
        for vendor in ["NVIDIA Corporation", "NVIDIA"] {
            let vendor = Path::new(&program_files).join(vendor);
            for product in [
                "NVIDIA Video Effects",
                "Video Effects SDK",
                "NVIDIA Video Effects SDK",
                "Maxine",
                "VFXSDK",
                "DLSS",
                "DLSS SDK",
                "NVIDIA Broadcast",
            ] {
                let dir = vendor.join(product);
                if !dir.is_dir() {
                    continue;
                }
                roots.push(dir.clone());
                // SDK installers can put the runtime under a version-numbered directory.
                let mut versions: Vec<_> = fs::read_dir(&dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .filter_map(|e| {
                        let name = e.file_name().into_string().ok()?;
                        let parts: Option<Vec<u32>> = name
                            .trim_start_matches(['v', 'V'])
                            .split('.')
                            .map(|n| n.parse().ok())
                            .collect();
                        parts.map(|v| (v, e.path()))
                    })
                    .collect();
                versions.sort_by(|a, b| b.0.cmp(&a.0));
                roots.extend(versions.into_iter().map(|(_, p)| p));
            }
        }
    }
    probe(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_features_require_complete_installations() {
        let root = env::temp_dir().join(format!("vice-runtime-scan-{}", std::process::id()));
        let bin = root.join("Maxine/bin");
        let model = root.join("DLSS/lib/Windows_x86_64/rel");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&model).unwrap();
        for file in VFG {
            fs::write(bin.join(file), []).unwrap();
        }
        fs::write(bin.join("nvVFXVideoSuperRes.dll"), []).unwrap();
        fs::write(model.join(FG[0]), []).unwrap();
        let found = probe(vec![root.join("Maxine"), root.join("DLSS")]);
        assert_eq!(found.vfg.as_ref(), Some(&bin));
        assert_eq!(found.dlss_fg.as_ref(), Some(&model));
        assert!(found.vsr.is_none() && found.neural.is_none() && !found.stale());
        fs::remove_file(bin.join("NVVideoEffects.dll")).unwrap();
        assert!(found.stale());
        fs::remove_dir_all(root).unwrap();
    }
}
