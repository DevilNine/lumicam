fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=LUMICAM_CAMERA_DIR");
    // binários da câmera do Windows (camera/, C++): embutidos no Lumicam.exe
    let cam = std::env::var("LUMICAM_CAMERA_DIR").unwrap_or_else(|_| {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../camera/x64/Release");
        let s = d.canonicalize().unwrap_or(d).display().to_string();
        // canonicalize no Windows devolve \\?\C:\...; include_bytes! aceita o caminho comum
        s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
    });
    for f in ["VCamSample.exe", "VCamSampleSource.dll"] {
        let p = std::path::Path::new(&cam).join(f);
        if !p.exists() {
            panic!("falta {} (compile camera/VCamSample.sln antes: veja README > Compilar)", p.display());
        }
        println!("cargo:rerun-if-changed={}", p.display());
    }
    println!("cargo:rustc-env=LUMICAM_CAMERA_DIR={cam}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico");
        r.set("ProductName", "Lumicam");
        r.set("FileDescription", "Lumicam: phone as webcam and speaker");
        r.set("CompanyName", "DevilNine");
        r.set("LegalCopyright", "MIT License");
        if let Err(e) = r.compile() {
            println!("cargo:warning=sem ícone no .exe: {e}");
        }
    }
}
