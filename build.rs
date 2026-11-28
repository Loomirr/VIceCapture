fn main() -> std::io::Result<()> {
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
