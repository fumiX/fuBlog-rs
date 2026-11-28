//! Compiles the SCSS theme (Bootstrap 5 + fumiX theme) into a single CSS file
//! that is embedded into the binary.

use std::{env, fs, path::PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let vendor_dir = manifest_dir.join("../../vendor");
    let scss_dir = manifest_dir.join("scss");
    println!("cargo::rerun-if-changed={}", scss_dir.display());
    println!("cargo::rerun-if-changed={}", vendor_dir.display());

    let options = grass::Options::default()
        .load_path(&vendor_dir)
        .load_path(&scss_dir)
        .style(grass::OutputStyle::Compressed)
        .quiet(true);
    let css = grass::from_path(scss_dir.join("main.scss"), &options)
        .unwrap_or_else(|e| panic!("Failed to compile SCSS: {e}"));

    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("style.css");
    fs::write(out, css).expect("Failed to write compiled CSS");
}
