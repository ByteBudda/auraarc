// Линковка системных библиотек, которые тянет unrar/unrar_sys (RAR-фича)
// и прочие зависимости auraarc-core в таргете windows-gnu.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=advapi32");
    }
}
