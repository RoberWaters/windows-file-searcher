//! Embeds the programs to install, if told where they are, and the manifest.

use std::fmt::Write;

const FROM: &str = "BUSCADOR_PROGRAMS";

fn main() {
    println!("cargo::rerun-if-env-changed={FROM}");
    let mut list = String::new();
    if let Some(dir) = std::env::var_os(FROM) {
        for name in [
            "buscador-service.exe",
            "buscador-window.exe",
            "buscador-reader.exe",
            "uninstall.exe",
        ] {
            let path = std::path::Path::new(&dir).join(name);
            assert!(
                path.is_absolute() && path.exists(),
                "missing {}",
                path.display()
            );
            println!("cargo::rerun-if-changed={}", path.display());
            let _ = write!(list, "({name:?}, include_bytes!({path:?})),");
        }
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("programs.rs");
    let code = format!("const PROGRAMS: &[person::Program] = &[{list}];");
    std::fs::write(out, code).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo::rerun-if-changed=../../assets/buscador.ico");
        winresource::WindowsResource::new()
            .set_icon("../../assets/buscador.ico")
            .set("ProductName", "Buscador")
            .set("FileDescription", "Buscador Setup")
            .set_manifest(MANIFEST)
            .compile()
            .unwrap();
    }
}

/// Runs without administrator rights: it asks for them later, for another process.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
  </windowsSettings></application>
  <dependency><dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
      processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly></dependency>
</assembly>"#;
