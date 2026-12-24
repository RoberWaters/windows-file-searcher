//! The program's icon and name.

fn main() {
    println!("cargo::rerun-if-changed=../../assets/buscador.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../assets/buscador.ico")
            .set("ProductName", "Buscador")
            .set("FileDescription", "Buscador")
            .compile()
            .unwrap();
    }
}
