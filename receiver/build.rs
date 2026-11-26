//! Windows builds embed the icon and manifest (packaging/windows/phonecam.rc).
fn main() {
    println!("cargo:rerun-if-changed=../packaging/windows/phonecam.rc");
    println!("cargo:rerun-if-changed=../packaging/windows/phonecam.ico");
    println!("cargo:rerun-if-changed=../packaging/windows/phonecam.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile_for(
            "../packaging/windows/phonecam.rc",
            ["phonecam"],
            embed_resource::NONE,
        )
        .manifest_required()
        .expect("embedding Windows resources");
    }
}
