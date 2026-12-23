fn main() {
    // The desktop shell is a Windows-first Tauri v2 app (MSI/NSIS bundles).
    // On Linux/CI the shared command core still compiles and is tested without
    // GTK/WebKit system libraries.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        tauri_build::build();
    }
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities/default.json");
}
