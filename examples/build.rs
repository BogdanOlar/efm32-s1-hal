fn main() {
    // `--nmagic` is required when memory section addresses are not aligned to 0x10000.
    println!("cargo:rustc-link-arg=--nmagic");

    // cortex-m-rt linker script.
    println!("cargo:rustc-link-arg=-Tlink.x");

    // defmt linker script.
    println!("cargo:rustc-link-arg=-Tdefmt.x");
}
