//! Pure-Rust JSON command router for Android JNI (100% unit-testable on host).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde::Serialize;

use crate::archive_ops;
use crate::codec_ops;
use crate::fs_ops;
use crate::progress::{self, ProgressSink};
use crate::vault_ops;

#[derive(Debug, Serialize)]
pub struct ApiResponse<T: Serialize> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn ok_json<T: Serialize>(value: T) -> String {
    serde_json::to_string(&ApiResponse {
        ok: true,
        data: Some(value),
        error: None,
    })
    .unwrap_or_else(|e| err_json(format!("serialize error: {e}")))
}

pub fn err_json(msg: impl Into<String>) -> String {
    serde_json::to_string(&ApiResponse::<()> {
        ok: false,
        data: None,
        error: Some(msg.into()),
    })
    .unwrap_or_else(|_| r#"{"ok":false,"error":"internal serialization error"}"#.to_string())
}

fn result_json<T: Serialize>(res: Result<T, String>) -> String {
    match res {
        Ok(v) => ok_json(v),
        Err(e) => err_json(e),
    }
}

fn parse_req<T: serde::de::DeserializeOwned>(payload: &str) -> Result<T, String> {
    serde_json::from_str(payload).map_err(|e| format!("Некорректный JSON-запрос: {e}"))
}

/// Dispatches any command (with optional op_id + progress sink for long operations).
pub fn dispatch(
    command: &str,
    payload_json: &str,
    op_id: Option<&str>,
    progress_sink: Option<ProgressSink>,
) -> String {
    let op_id_eff = op_id.unwrap_or("sync-op");
    let run_cancellable = |f: Box<dyn FnOnce(Arc<AtomicBool>) -> String>| -> String {
        progress::run_with_progress(op_id_eff, progress_sink, f)
    };

    match command {
        // ---- Engine / HYBR Codec ----
        "codec.info" => ok_json(codec_ops::codec_info()),
        "codec.probe_file" => match parse_req(payload_json) {
            Ok(req) => result_json(codec_ops::probe_file_hybr(req)),
            Err(e) => err_json(e),
        },

        // ---- Filesystem ----
        "fs.list_dir" => match parse_req(payload_json) {
            Ok(req) => result_json(fs_ops::list_dir(req)),
            Err(e) => err_json(e),
        },
        "fs.storage_info" => match parse_req::<fs_ops::PathReq>(payload_json) {
            Ok(req) => result_json(fs_ops::storage_info(&req.path)),
            Err(e) => err_json(e),
        },
        "fs.search" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |cancel| {
                result_json(fs_ops::search_files(req, cancel))
            })),
            Err(e) => err_json(e),
        },
        "fs.scan_categories" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |cancel| {
                result_json(fs_ops::scan_categories(req, cancel))
            })),
            Err(e) => err_json(e),
        },
        "fs.create_dir" => match parse_req::<fs_ops::PathReq>(payload_json) {
            Ok(req) => result_json(fs_ops::create_dir(&req.path)),
            Err(e) => err_json(e),
        },
        "fs.rename" => match parse_req::<fs_ops::RenameReq>(payload_json) {
            Ok(req) => result_json(fs_ops::rename_path(&req.from, &req.to)),
            Err(e) => err_json(e),
        },
        "fs.delete" => match parse_req::<fs_ops::DeletePathsReq>(payload_json) {
            Ok(req) => result_json(fs_ops::delete_paths(&req.paths)),
            Err(e) => err_json(e),
        },
        "fs.copy" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |cancel| {
                result_json(fs_ops::copy_paths(req, cancel))
            })),
            Err(e) => err_json(e),
        },
        "fs.move" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |cancel| {
                result_json(fs_ops::move_paths(req, cancel))
            })),
            Err(e) => err_json(e),
        },
        "fs.details" => match parse_req(payload_json) {
            Ok(req) => result_json(fs_ops::file_details(req)),
            Err(e) => err_json(e),
        },

        // ---- Archives (AuraArc Core) ----
        "archive.probe" => match parse_req::<fs_ops::PathReq>(payload_json) {
            Ok(req) => result_json(archive_ops::probe_archive(&req.path)),
            Err(e) => err_json(e),
        },
        "archive.list" => match parse_req(payload_json) {
            Ok(req) => result_json(archive_ops::list_archive(req)),
            Err(e) => err_json(e),
        },
        "archive.compress" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::compress_archive(req))
            })),
            Err(e) => err_json(e),
        },
        "archive.extract" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::extract_archive(req))
            })),
            Err(e) => err_json(e),
        },
        "archive.test" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::test_archive(req))
            })),
            Err(e) => err_json(e),
        },
        "archive.append_aura" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::append_aura(req))
            })),
            Err(e) => err_json(e),
        },
        "archive.rename_aura_entry" => match parse_req(payload_json) {
            Ok(req) => result_json(archive_ops::rename_aura_entry(req)),
            Err(e) => err_json(e),
        },
        "archive.gc_aura" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::gc_aura(req))
            })),
            Err(e) => err_json(e),
        },
        "archive.join_volumes" => match parse_req(payload_json) {
            Ok(req) => run_cancellable(Box::new(move |_cancel| {
                result_json(archive_ops::join_aura_volumes(req))
            })),
            Err(e) => err_json(e),
        },

        // ---- ML-KEM-768 Key & Password Vault ----
        "vault.status" => match parse_req::<vault_ops::VaultPathReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_status(&req.vault_path)),
            Err(e) => err_json(e),
        },
        "vault.create" => match parse_req::<vault_ops::VaultPasswordReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_create(
                &req.vault_path,
                &req.master_password,
            )),
            Err(e) => err_json(e),
        },
        "vault.unlock" => match parse_req::<vault_ops::VaultPasswordReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_unlock(
                &req.vault_path,
                &req.master_password,
            )),
            Err(e) => err_json(e),
        },
        "vault.lock" => result_json(vault_ops::vault_lock()),
        "vault.change_master_password" => {
            match parse_req::<vault_ops::ChangeMasterPasswordReq>(payload_json) {
                Ok(req) => result_json(vault_ops::vault_change_master_password(&req.new_password)),
                Err(e) => err_json(e),
            }
        }
        "vault.list_keys" => result_json(vault_ops::vault_list_keys()),
        "vault.generate_keypair" => match parse_req(payload_json) {
            Ok(req) => result_json(vault_ops::vault_generate_keypair(req)),
            Err(e) => err_json(e),
        },
        "vault.import_key_file" => match parse_req(payload_json) {
            Ok(req) => result_json(vault_ops::vault_import_key_file(req)),
            Err(e) => err_json(e),
        },
        "vault.import_public_key_b64" => match parse_req(payload_json) {
            Ok(req) => result_json(vault_ops::vault_import_public_key_b64(req)),
            Err(e) => err_json(e),
        },
        "vault.export_public_key" => match parse_req(payload_json) {
            Ok(req) => result_json(vault_ops::vault_export_public_key(req)),
            Err(e) => err_json(e),
        },
        "vault.export_keypair" => match parse_req(payload_json) {
            Ok(req) => result_json(vault_ops::vault_export_keypair(req)),
            Err(e) => err_json(e),
        },
        "vault.set_default_key" => match parse_req::<vault_ops::FingerprintReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_set_default_key(&req.fingerprint)),
            Err(e) => err_json(e),
        },
        "vault.remove_key" => match parse_req::<vault_ops::FingerprintReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_remove_key(&req.fingerprint)),
            Err(e) => err_json(e),
        },
        "vault.list_bindings" => result_json(vault_ops::vault_list_bindings()),
        "vault.bind_archive" => match parse_req::<vault_ops::BindArchiveReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_bind_archive(
                &req.archive_path,
                &req.key_fingerprint,
            )),
            Err(e) => err_json(e),
        },
        "vault.list_passwords" => result_json(vault_ops::vault_list_passwords()),
        "vault.remember_password" => match parse_req::<vault_ops::RememberPasswordReq>(payload_json)
        {
            Ok(req) => result_json(vault_ops::vault_remember_password(
                &req.archive_path,
                &req.password,
            )),
            Err(e) => err_json(e),
        },
        "vault.remove_password" => match parse_req::<vault_ops::RemovePasswordReq>(payload_json) {
            Ok(req) => result_json(vault_ops::vault_remove_password(req.index)),
            Err(e) => err_json(e),
        },
        "vault.clear_passwords" => result_json(vault_ops::vault_clear_passwords()),

        other => err_json(format!("Неизвестная команда ядра Aura: {other}")),
    }
}
