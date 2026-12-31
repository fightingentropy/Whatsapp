#[path = "../../src/native/build.rs"]
mod apple;
fn main() {
    // Host tests compile the desktop side of the shared worker. They
    // recognize the desktop cfg, but always use the portable implementation.
    println!("cargo::rustc-check-cfg=cfg(blood_text)");
    apple::build(std::path::Path::new("../.."));
}
