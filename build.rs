use std::{env, fs, io, path::PathBuf};
use windows::{
    Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
    core::s,
};

fn compile_nis() -> io::Result<()> {
    let main = "third_party/nis/NIS_Main.hlsl";
    let header = "third_party/nis/NIS_Scaler.h";
    println!("cargo:rerun-if-changed={main}");
    println!("cargo:rerun-if-changed={header}");
    let source = fs::read_to_string(main)?
        .replace("#include \"NIS_Scaler.h\"", &fs::read_to_string(header)?);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // SDK FP32 group sizes for NVIDIA and other D3D11 adapters.
    for threads in [128, 256] {
        for (name, scaler) in [("scale", 1), ("sharpen", 0)] {
            for (space, hdr) in [("sdr", 0), ("pq", 2)] {
                let shader = format!(
                    "#define NIS_SCALER {scaler}\n#define NIS_THREAD_GROUP_SIZE {threads}\n#define NIS_HDR_MODE {hdr}\n{source}"
                );
                let mut code = None;
                let mut errors = None;
                unsafe {
                    if let Err(e) = D3DCompile(
                        shader.as_ptr().cast(),
                        shader.len(),
                        s!("NIS_Main.hlsl"),
                        None,
                        None,
                        s!("main"),
                        s!("cs_5_0"),
                        D3DCOMPILE_OPTIMIZATION_LEVEL3,
                        0,
                        &mut code,
                        Some(&mut errors),
                    ) {
                        let message = errors
                            .map(|blob| {
                                String::from_utf8_lossy(std::slice::from_raw_parts(
                                    blob.GetBufferPointer().cast(),
                                    blob.GetBufferSize(),
                                ))
                                .into_owned()
                            })
                            .unwrap_or_else(|| e.to_string());
                        return Err(io::Error::other(message));
                    }
                    let blob = code.unwrap();
                    fs::write(
                        out.join(format!("nis_{name}_{threads}_{space}.cso")),
                        std::slice::from_raw_parts(
                            blob.GetBufferPointer().cast::<u8>(),
                            blob.GetBufferSize(),
                        ),
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=effects/nvenc.cpp");
    println!("cargo:rerun-if-changed=effects/rtx_hdr.cpp");
    println!("cargo:rerun-if-changed=third_party/nvenc/nvEncodeAPI.h");
    println!("cargo:rerun-if-changed=effects/hd60x.cpp");
    cc::Build::new()
        .cpp(true)
        .file("effects/hd60x.cpp")
        .file("effects/nvenc.cpp")
        .file("effects/rtx_hdr.cpp")
        .include("third_party/nvenc")
        .compile("vice_nvenc");
    compile_nis()?;
    println!("cargo:rerun-if-changed=assets/VIceCapture.ico");
    println!("cargo:rerun-if-changed=assets/wordmark.ico");
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/VIceCapture.ico", "1")
        .set_icon_with_id("assets/wordmark.ico", "2")
        .set("ProductName", "VIce Capture")
        .set("FileDescription", "VIce Capture")
        .set("InternalName", "VIceCapture")
        .set("OriginalFilename", "VIceCapture.exe")
        .compile()
}
