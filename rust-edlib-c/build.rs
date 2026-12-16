fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=sonames.txt");

    // ABI 1 is independent of the release version. MSVC derives the DLL
    // name in the import library from the Cargo library target instead.
    let (system, option) = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => ("Linux=", "-soname"),
        Ok("macos") => (
            "Darwin=",
            "-compatibility_version,1.0.0,-current_version,1.0.0,-install_name",
        ),
        _ => return,
    };
    let name = include_str!("sonames.txt")
        .lines()
        .find_map(|line| line.strip_prefix(system))
        .expect("missing loader identity in sonames.txt");
    println!("cargo::rustc-link-arg-cdylib=-Wl,{option},{name}");
}
