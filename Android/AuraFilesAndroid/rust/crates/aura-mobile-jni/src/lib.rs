//! Android JNI entry points for AuraFiles (`com.aura.files.nativecore.AuraNativeBridge`).
//!
//! Every exported `extern "system"` symbol is guarded by `std::panic::catch_unwind`
//! so a Rust panic is translated into a clean JSON error rather than aborting ART.

pub mod archive_ops;
pub mod bridge;
pub mod codec_ops;
pub mod fs_ops;
pub mod progress;
pub mod vault_ops;

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

use crate::progress::{ProgressEvent, ProgressSink};

fn jstr_to_string(env: &mut JNIEnv, s: JString) -> Result<String, String> {
    env.get_string(&s)
        .map(|js| js.into())
        .map_err(|e| format!("JNI get_string failed: {e}"))
}

fn string_to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_aura_files_nativecore_AuraNativeBridge_nativeInit(
    mut env: JNIEnv,
    _class: JClass,
    app_data_dir: JString,
) -> jstring {
    #[cfg(target_os = "android")]
    {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("AuraCoreJNI"),
        );
    }
    let out = std::panic::catch_unwind(AssertUnwindSafe(|| {
        // Ensure std::env::temp_dir() / tempfile::tempdir() uses app-private
        // writable storage on Android instead of restricted /data/local/tmp.
        if let Ok(data_dir) = jstr_to_string(&mut env, app_data_dir) {
            if !data_dir.is_empty() {
                let tmp = std::path::PathBuf::from(&data_dir).join("tmp");
                if std::fs::create_dir_all(&tmp).is_ok() {
                    // Called once during engine init before worker operations start.
                    std::env::set_var("TMPDIR", &tmp);
                }
            }
        }
        bridge::dispatch("codec.info", "{}", None, None)
    }))
    .unwrap_or_else(|_| bridge::err_json("Panic during AuraCore nativeInit"));
    string_to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_aura_files_nativecore_AuraNativeBridge_nativeCall(
    mut env: JNIEnv,
    _class: JClass,
    command: JString,
    payload_json: JString,
) -> jstring {
    let out = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let cmd = match jstr_to_string(&mut env, command) {
            Ok(s) => s,
            Err(e) => return bridge::err_json(e),
        };
        let payload = match jstr_to_string(&mut env, payload_json) {
            Ok(s) => s,
            Err(e) => return bridge::err_json(e),
        };
        bridge::dispatch(&cmd, &payload, None, None)
    }))
    .unwrap_or_else(|_| bridge::err_json("Internal native panic in AuraCore"));

    string_to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_aura_files_nativecore_AuraNativeBridge_nativeCallWithProgress(
    mut env: JNIEnv,
    _class: JClass,
    command: JString,
    payload_json: JString,
    op_id: JString,
    callback: JObject,
) -> jstring {
    let out = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let cmd = match jstr_to_string(&mut env, command) {
            Ok(s) => s,
            Err(e) => return bridge::err_json(e),
        };
        let payload = match jstr_to_string(&mut env, payload_json) {
            Ok(s) => s,
            Err(e) => return bridge::err_json(e),
        };
        let op_id_str = match jstr_to_string(&mut env, op_id) {
            Ok(s) => s,
            Err(e) => return bridge::err_json(e),
        };

        let sink: Option<ProgressSink> = if callback.is_null() {
            None
        } else {
            match (env.get_java_vm(), env.new_global_ref(callback)) {
                (Ok(vm), Ok(cb_ref)) => Some(Arc::new(move |evt: &ProgressEvent| {
                    if let Ok(json) = serde_json::to_string(evt) {
                        if let Ok(mut cb_env) = vm.attach_current_thread_as_daemon() {
                            if let Ok(jjson) = cb_env.new_string(&json) {
                                let _ = cb_env.call_method(
                                    cb_ref.as_obj(),
                                    "onProgress",
                                    "(Ljava/lang/String;)V",
                                    &[JValue::Object(&jjson)],
                                );
                                if cb_env.exception_check().unwrap_or(false) {
                                    let _ = cb_env.exception_clear();
                                }
                            }
                        }
                    }
                })),
                _ => None,
            }
        };

        bridge::dispatch(&cmd, &payload, Some(&op_id_str), sink)
    }))
    .unwrap_or_else(|_| bridge::err_json("Internal native panic in AuraCore"));

    string_to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_aura_files_nativecore_AuraNativeBridge_nativeCancelOperation(
    mut env: JNIEnv,
    _class: JClass,
    op_id: JString,
) -> jboolean {
    let ok = std::panic::catch_unwind(AssertUnwindSafe(|| match jstr_to_string(&mut env, op_id) {
        Ok(id) => progress::cancel_operation(&id),
        Err(_) => false,
    }))
    .unwrap_or(false);
    if ok {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::bridge::dispatch;
    use serde_json::{json, Value};
    use std::sync::{Mutex, OnceLock};

    fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn parse(raw: &str) -> Value {
        serde_json::from_str(raw).expect("valid json response")
    }

    #[test]
    fn end_to_end_aura_hybr_ml_kem_vault_and_fs_workflow() {
        let _guard = test_guard();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 1. Engine & HYBR codec info
        let info = parse(&dispatch("codec.info", "{}", None, None));
        assert_eq!(info["ok"], true);
        assert_eq!(info["data"]["hybr_magic"], "HYBR");

        // 2. Create sample files & folder via fs_ops
        let work = root.join("docs");
        let mk = parse(&dispatch(
            "fs.create_dir",
            &json!({"path": work.to_string_lossy()}).to_string(),
            None,
            None,
        ));
        assert_eq!(mk["ok"], true);

        let f1 = work.join("report.txt");
        let f2 = work.join("notes.md");
        std::fs::write(&f1, "Aura Codec HYBR Split-LZ rANS FastCDC! ".repeat(400)).unwrap();
        std::fs::write(&f2, "# AuraFiles Mobile\nPost-quantum ML-KEM-768 test.\n".repeat(120))
            .unwrap();

        // 3. List dir & BLAKE3 details
        let listed = parse(&dispatch(
            "fs.list_dir",
            &json!({"path": work.to_string_lossy(), "sort_by": "name"}).to_string(),
            None,
            None,
        ));
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["data"]["total_files"], 2);

        let details = parse(&dispatch(
            "fs.details",
            &json!({"path": f1.to_string_lossy(), "compute_blake3": true}).to_string(),
            None,
            None,
        ));
        assert_eq!(details["ok"], true);
        assert_eq!(details["data"]["blake3_hex"].as_str().unwrap().len(), 64);

        // 4. Direct HYBR Codec Lab probe
        let probe = parse(&dispatch(
            "codec.probe_file",
            &json!({"path": f1.to_string_lossy(), "level": 5}).to_string(),
            None,
            None,
        ));
        assert_eq!(probe["ok"], true, "probe failed: {probe}");
        assert_eq!(probe["data"]["blake3_verified"], true);
        assert_eq!(probe["data"]["fec_verified"], true);
        assert!(probe["data"]["ratio_percent"].as_f64().unwrap() < 20.0);

        // 5. Create Vault + Generate ML-KEM-768 keypair
        let vault_path = root.join("keystore.vault");
        let vc = parse(&dispatch(
            "vault.create",
            &json!({
                "vault_path": vault_path.to_string_lossy(),
                "master_password": "TestMasterPassword123!"
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(vc["ok"], true, "vault.create: {vc}");
        assert_eq!(vc["data"]["unlocked"], true);

        let kp = parse(&dispatch(
            "vault.generate_keypair",
            &json!({"label": "Мобильный ключ", "set_default": true}).to_string(),
            None,
            None,
        ));
        assert_eq!(kp["ok"], true, "generate_keypair: {kp}");
        let fp = kp["data"]["fingerprint"].as_str().unwrap().to_string();

        // 6. Compress into ML-KEM-768 encrypted + FastCDC dedup .aura archive using HYBR
        let aura_out = root.join("mobile_backup.aura");
        let comp = parse(&dispatch(
            "archive.compress",
            &json!({
                "sources": [work.to_string_lossy()],
                "output_path": aura_out.to_string_lossy(),
                "format": "aura",
                "level": 9,
                "method": "hybr",
                "dedup": true,
                "auth_mode": "ml_kem_self",
                "key_fingerprint": fp
            })
            .to_string(),
            Some("op-compress-1"),
            None,
        ));
        assert_eq!(comp["ok"], true, "compress failed: {comp}");
        assert!(aura_out.exists());

        // 7. Probe & List .aura automatically unlocked via Vault UID binding!
        let ap = parse(&dispatch(
            "archive.probe",
            &json!({"path": aura_out.to_string_lossy()}).to_string(),
            None,
            None,
        ));
        assert_eq!(ap["ok"], true);
        assert_eq!(ap["data"]["is_aura"], true);
        assert_eq!(ap["data"]["is_kem"], true);
        assert_eq!(ap["data"]["can_auto_unlock"], true);

        let al = parse(&dispatch(
            "archive.list",
            &json!({"path": aura_out.to_string_lossy()}).to_string(),
            None,
            None,
        ));
        assert_eq!(al["ok"], true, "archive.list failed: {al}");
        assert_eq!(al["data"]["total_files"], 2);

        // 8. BLAKE3 integrity test
        let verified = parse(&dispatch(
            "archive.test",
            &json!({"path": aura_out.to_string_lossy()}).to_string(),
            Some("op-verify-1"),
            None,
        ));
        assert_eq!(verified["ok"], true, "archive.test failed: {verified}");
        assert_eq!(verified["data"]["ok"], true);

        // 9. Append a file + Tombstone delete + GC compact
        let f3 = root.join("extra.txt");
        std::fs::write(&f3, "Added later on Android! ".repeat(100)).unwrap();
        let appended = parse(&dispatch(
            "archive.append_aura",
            &json!({
                "path": aura_out.to_string_lossy(),
                "add_files": [f3.to_string_lossy()],
                "remove_names": ["docs/notes.md"],
                "level": 9,
                "method": "hybr"
            })
            .to_string(),
            Some("op-append-1"),
            None,
        ));
        assert_eq!(appended["ok"], true, "append failed: {appended}");
        assert_eq!(appended["data"]["tombstones_count"], 1);

        let gced = parse(&dispatch(
            "archive.gc_aura",
            &json!({
                "path": aura_out.to_string_lossy(),
                "level": 9,
                "method": "hybr"
            })
            .to_string(),
            Some("op-gc-1"),
            None,
        ));
        assert_eq!(gced["ok"], true, "gc failed: {gced}");

        // 10. Extract to destination & verify restored file matches bit-for-bit
        let out_dir = root.join("extracted");
        let ext = parse(&dispatch(
            "archive.extract",
            &json!({
                "path": aura_out.to_string_lossy(),
                "output_dir": out_dir.to_string_lossy()
            })
            .to_string(),
            Some("op-extract-1"),
            None,
        ));
        assert_eq!(ext["ok"], true, "extract failed: {ext}");
        assert_eq!(
            std::fs::read(out_dir.join("docs/report.txt")).unwrap(),
            std::fs::read(&f1).unwrap()
        );
        assert_eq!(
            std::fs::read(out_dir.join("extra.txt")).unwrap(),
            std::fs::read(&f3).unwrap()
        );

        // 11. Multi-format ZIP compress & extract via aura-arc
        let zip_out = root.join("share.zip");
        let zc = parse(&dispatch(
            "archive.compress",
            &json!({
                "sources": [f1.to_string_lossy()],
                "output_path": zip_out.to_string_lossy(),
                "format": "zip",
                "level": 6
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(zc["ok"], true, "zip compress failed: {zc}");
        let zl = parse(&dispatch(
            "archive.list",
            &json!({"path": zip_out.to_string_lossy()}).to_string(),
            None,
            None,
        ));
        assert_eq!(zl["ok"], true);
        assert_eq!(zl["data"]["total_files"], 1);

        // 12. Lock vault & verify locked
        let locked = parse(&dispatch("vault.lock", "{}", None, None));
        assert_eq!(locked["ok"], true);
    }

    #[test]
    fn password_aura_multivolume_rename_and_fs_transfer_workflow() {
        let _guard = test_guard();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src_dir = root.join("src_data");
        std::fs::create_dir_all(&src_dir).unwrap();

        let big = src_dir.join("payload.bin");
        // 600 KiB structured data to exercise HYBR + multi-volume
        let mut payload = Vec::with_capacity(600 * 1024);
        for i in 0..(600 * 1024 / 4) {
            payload.extend_from_slice(&(i as u32).to_le_bytes());
        }
        std::fs::write(&big, &payload).unwrap();
        let txt = src_dir.join("readme.txt");
        std::fs::write(&txt, "AuraFiles mobile test file\n".repeat(50)).unwrap();

        // FS copy + search + category scan
        let copy_dest = root.join("copied");
        let cp = parse(&dispatch(
            "fs.copy",
            &json!({
                "sources": [txt.to_string_lossy()],
                "dest_dir": copy_dest.to_string_lossy(),
                "overwrite": true
            })
            .to_string(),
            Some("op-copy"),
            None,
        ));
        assert_eq!(cp["ok"], true);
        assert_eq!(cp["data"]["processed"], 1);
        assert!(copy_dest.join("readme.txt").exists());

        let search = parse(&dispatch(
            "fs.search",
            &json!({"root": root.to_string_lossy(), "query": "readme"}).to_string(),
            None,
            None,
        ));
        assert_eq!(search["ok"], true);
        assert!(search["data"].as_array().unwrap().len() >= 2);

        let scan = parse(&dispatch(
            "fs.scan_categories",
            &json!({"root": root.to_string_lossy(), "max_depth": 4}).to_string(),
            None,
            None,
        ));
        assert_eq!(scan["ok"], true);
        assert!(scan["data"]["total_files"].as_u64().unwrap() >= 3);

        // Password-encrypted .aura (Argon2id + XChaCha20) + rename entry in-place
        let pw_arc = root.join("secret.aura");
        let c_pw = parse(&dispatch(
            "archive.compress",
            &json!({
                "sources": [src_dir.to_string_lossy()],
                "output_path": pw_arc.to_string_lossy(),
                "format": "aura",
                "level": 5,
                "method": "hybr",
                "auth_mode": "password",
                "password": "StrongMobilePassword!"
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(c_pw["ok"], true, "pw compress failed: {c_pw}");

        let ren = parse(&dispatch(
            "archive.rename_aura_entry",
            &json!({
                "path": pw_arc.to_string_lossy(),
                "old_name": "src_data/readme.txt",
                "new_name": "src_data/renamed.txt",
                "password": "StrongMobilePassword!"
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(ren["ok"], true, "rename failed: {ren}");
        let entries = ren["data"]["entries"].as_array().unwrap();
        assert!(entries
            .iter()
            .any(|e| e["path"].as_str() == Some("src_data/renamed.txt")));

        let ver = parse(&dispatch(
            "archive.test",
            &json!({
                "path": pw_arc.to_string_lossy(),
                "password": "StrongMobilePassword!"
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(ver["ok"], true, "pw verify failed: {ver}");

        // Multi-volume .aura: split, probe, list, extract from volume 1, join volumes
        let mv_dir = root.join("mv");
        std::fs::create_dir_all(&mv_dir).unwrap();
        // Incompressible pseudo-random payload so multi-volume genuinely creates >= 2 volumes
        let mut rng_data = vec![0u8; 320 * 1024];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for chunk in rng_data.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let b = x.to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&b[..n]);
        }
        let rand_file = mv_dir.join("random.bin");
        std::fs::write(&rand_file, &rng_data).unwrap();

        let mv_out = root.join("split_test.aura");
        let mv_comp = parse(&dispatch(
            "archive.compress",
            &json!({
                "sources": [rand_file.to_string_lossy()],
                "output_path": mv_out.to_string_lossy(),
                "format": "aura",
                "level": 1,
                "method": "hybr",
                "volume_size_bytes": 128 * 1024
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(mv_comp["ok"], true, "mv compress failed: {mv_comp}");
        let vol_paths = mv_comp["data"]["volume_paths"].as_array().unwrap();
        assert!(vol_paths.len() >= 2, "expected >=2 volumes, got: {mv_comp}");
        let vol1 = vol_paths[0].as_str().unwrap();

        let mv_probe = parse(&dispatch(
            "archive.probe",
            &json!({"path": vol1}).to_string(),
            None,
            None,
        ));
        assert_eq!(mv_probe["ok"], true);
        assert_eq!(mv_probe["data"]["is_multivolume"], true);
        assert!(mv_probe["data"]["volume_count"].as_u64().unwrap() >= 2);

        let joined_out = root.join("joined_single.aura");
        let joined = parse(&dispatch(
            "archive.join_volumes",
            &json!({
                "any_volume_path": vol1,
                "output_path": joined_out.to_string_lossy()
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(joined["ok"], true, "join_volumes failed: {joined}");
        assert!(joined_out.exists());

        let mv_ext_dir = root.join("mv_extracted");
        let mv_ext = parse(&dispatch(
            "archive.extract",
            &json!({
                "path": joined_out.to_string_lossy(),
                "output_dir": mv_ext_dir.to_string_lossy()
            })
            .to_string(),
            None,
            None,
        ));
        assert_eq!(mv_ext["ok"], true, "mv extract failed: {mv_ext}");
        assert_eq!(std::fs::read(mv_ext_dir.join("random.bin")).unwrap(), rng_data);

        // Vault export .key/.pub + change master password + re-unlock + import key file
        let v_path = root.join("v2.vault");
        assert_eq!(
            parse(&dispatch(
                "vault.create",
                &json!({"vault_path": v_path.to_string_lossy(), "master_password": "oldpw"}).to_string(),
                None, None
            ))["ok"],
            true
        );
        let k = parse(&dispatch(
            "vault.generate_keypair",
            &json!({"label": "BackupKey", "set_default": true}).to_string(),
            None, None
        ));
        let fp = k["data"]["fingerprint"].as_str().unwrap().to_string();
        let key_file = root.join("backup.key");
        let exp = parse(&dispatch(
            "vault.export_keypair",
            &json!({"fingerprint": fp, "output_path": key_file.to_string_lossy()}).to_string(),
            None, None
        ));
        assert_eq!(exp["ok"], true, "export_keypair failed: {exp}");
        assert!(key_file.exists());

        assert_eq!(
            parse(&dispatch(
                "vault.change_master_password",
                &json!({"new_password": "newpw"}).to_string(),
                None, None
            ))["ok"],
            true
        );
        assert_eq!(parse(&dispatch("vault.lock", "{}", None, None))["ok"], true);
        assert_eq!(
            parse(&dispatch(
                "vault.unlock",
                &json!({"vault_path": v_path.to_string_lossy(), "master_password": "oldpw"}).to_string(),
                None, None
            ))["ok"],
            false
        );
        assert_eq!(
            parse(&dispatch(
                "vault.unlock",
                &json!({"vault_path": v_path.to_string_lossy(), "master_password": "newpw"}).to_string(),
                None, None
            ))["ok"],
            true
        );
        let imp = parse(&dispatch(
            "vault.import_key_file",
            &json!({"path": key_file.to_string_lossy(), "label": "Reimported", "set_default": false}).to_string(),
            None, None
        ));
        assert_eq!(imp["ok"], true, "import_key_file failed: {imp}");
        assert_eq!(parse(&dispatch("vault.lock", "{}", None, None))["ok"], true);
    }
}
