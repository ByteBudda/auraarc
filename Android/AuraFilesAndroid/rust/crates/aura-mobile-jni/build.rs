use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // 1. Android Bionic includes pthreads inside libc.so, so there is no
        //    standalone libpthread. Transitive crates like unrar_sys emit
        //    `-lpthread` on Unix; an empty archive stub satisfies lld cleanly.
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let stub = out_dir.join("libpthread.a");
        if !stub.exists() {
            fs::write(&stub, b"!<arch>\n").expect("write libpthread.a stub");
        }
        println!("cargo:rustc-link-search=native={}", out_dir.display());

        // 2. Statically link LLVM libc++ + libc++abi from the active NDK
        //    clang sysroot for unrar_sys (C++), keeping libaura_mobile_jni.so
        //    100% self-contained with zero external libc++_shared.so needed.
        //    Also enforce --no-undefined so dlopen() can never fail at runtime.
        println!("cargo:rustc-cdylib-link-arg=-Wl,--no-undefined");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-Bstatic");
        println!("cargo:rustc-cdylib-link-arg=-lc++_static");
        println!("cargo:rustc-cdylib-link-arg=-lc++abi");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-Bdynamic");
        println!("cargo:rustc-cdylib-link-arg=-lc");
        println!("cargo:rustc-cdylib-link-arg=-lm");
        println!("cargo:rustc-cdylib-link-arg=-ldl");
    }
}
