//! Sets `FREEZESHOT_VERSION`: the package version plus `FREEZESHOT_VERSION_SUFFIX` (e.g. `-dev.205+abc1234` for builds of
//! main: the commits up to it, and the commit), so `freezeshot --version` tells which build it is.

fn main() {
    println!("cargo::rerun-if-env-changed=FREEZESHOT_VERSION_SUFFIX");
    println!(
        "cargo::rustc-env=FREEZESHOT_VERSION={}{}",
        std::env::var("CARGO_PKG_VERSION").unwrap_or_default(),
        std::env::var("FREEZESHOT_VERSION_SUFFIX").unwrap_or_default()
    );
}
