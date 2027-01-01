fn main() {
    println!("cargo:rerun-if-changed=src/catch.cpp");
    if std::env::var("TARGET").unwrap() != "x86_64-pc-windows-msvc" {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .flag("/EHsc")
        .file("src/catch.cpp")
        .compile("catch");
    // Registration APIs do not have a 'self' parameter. Give each child its
    // own fixed function addresses even on a worker created by that child.
    let mut slots = String::from("[");
    for i in 0..128 {
        slots.push_str(&format!("bind::<{i}>,"));
    }
    slots.push(']');
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("slots.rs"),
        slots,
    )
    .unwrap();
}
