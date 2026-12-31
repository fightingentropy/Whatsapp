#[path = "src/native/build.rs"]
mod apple;
fn main() {
    // The packaged desktop supplies a single text engine to Metal and
    // OpenGL. Exclude the standalone implementation from that library.
    println!("cargo::rustc-check-cfg=cfg(blood_text)");
    println!("cargo::rerun-if-env-changed=WHATSAPP_BLOOD_TEXT");
    if std::env::var("WHATSAPP_BLOOD_TEXT").as_deref() == Ok("1") {
        println!("cargo::rustc-cfg=blood_text");
    }
    apple::build(std::path::Path::new("."));
}
