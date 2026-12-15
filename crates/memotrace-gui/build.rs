fn main() {
    println!("cargo:rerun-if-changed=../../assets/folio.ico");
    println!("cargo:rerun-if-changed=../../assets/folio-icon.png");

    #[cfg(target_os = "windows")]
    embed_windows_icon();
}

#[cfg(target_os = "windows")]
fn embed_windows_icon() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("../../assets/folio.ico");
    let Ok(ico_abs) = std::fs::canonicalize(&ico_path) else {
        return;
    };
    let ico_clean = ico_abs
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "\\\\");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_file = out_dir.join("folio_icon.rc");
    let res_file = out_dir.join("folio_icon.res");

    let rc_content = format!("1 ICON \"{}\"\r\n", ico_clean);
    if std::fs::write(&rc_file, rc_content).is_err() {
        return;
    }

    let rc_exe = find_rc_exe().unwrap_or_else(|| PathBuf::from("rc.exe"));
    let status = Command::new(rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status();

    if let Ok(s) = status {
        if s.success() && Path::new(&res_file).exists() {
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
    }
}

#[cfg(target_os = "windows")]
fn find_rc_exe() -> Option<std::path::PathBuf> {
    let kits = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<_> = std::fs::read_dir(kits)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for v in versions.into_iter().rev() {
        let candidate = v.join("x64").join("rc.exe");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    None
}
