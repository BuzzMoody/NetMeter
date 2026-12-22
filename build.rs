// Embeds the application manifest without needing rc.exe / windres.
//
// The manifest matters more than usual here:
//  * supportedOS (Windows 8+) is REQUIRED for WS_EX_LAYERED on child windows,
//    which is how the meter draws with per-pixel alpha inside the taskbar.
//  * PerMonitorV2 DPI awareness keeps text crisp at 125/150/175/200 %.
fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest::embed_manifest_file("app.manifest").expect("unable to embed manifest");
    }
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=build.rs");
}
