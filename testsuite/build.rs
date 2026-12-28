fn main() {
    // `--nmagic` is required when memory section addresses are not aligned to 0x10000.
    println!("cargo:rustc-link-arg=--nmagic");

    // cortex-m-rt linker script.
    println!("cargo:rustc-link-arg=-Tlink.x");

    // embedded-test linker script + rust-analyzer "Run Test" button support.
    println!("cargo:rustc-link-arg=-Tembedded-test.x");
    println!("cargo:rustc-check-cfg=cfg(rust_analyzer)");

    // defmt linker script (defmt is always enabled in the testsuite).
    println!("cargo:rustc-link-arg=-Tdefmt.x");
}
