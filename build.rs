fn main() {
    if std::path::Path::new("ui/main.slint").exists() {
        slint_build::compile("ui/main.slint").expect("Failed to compile ui/main.slint");
    }
    println!("cargo:rerun-if-changed=ui/");
}
