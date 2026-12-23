with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'r', encoding='utf-8') as f:
    content = f.read()

old = '''let saved2 = saved.clone();
                                app_entity.update(app, |this, cx| match saved {
                                    Ok(()) => {
                                        this.kem_key = Some(sk.clone());
                                        this.kem_key_from =
                                            Some(file.to_string_lossy().to_string());
                                        this.settings.kem_keyfile =
                                            Some(file.to_string_lossy().to_string());
                                        // Раунд 58 (49): ключ попадает в контейнер
                                        this.add_key_to_container(&file.to_string_lossy());
                                        // Аудит 2026-12-13 (К-2): plaintext .key
                                        // удаляем, только если секрет подтверждённо
                                        // записан в vault НА ДИСКЕ (перечитaли файл
                                        // хранилища свежим load-ом).
                                        if let Some(pw) = this.keystore_pw.clone() {
                                            let fp =
                                                auraarc_core::vault::fingerprint_of(pk.as_bytes());
                                            let vaulted = crate::keystore::load(&pw)
                                                .map(|v| v.secret_by_fingerprint(&fp).is_some())
                                                .unwrap_or(false);
                                            if vaulted {
                                                let _ = std::fs::remove_file(&file);
                                                crate::startup::log(
                                                    "ML-KEM: plaintext .key удалён \
                                                      (секрет в vault)",
                                                );
                                            } else {
                                                crate::startup::log(
                                                    "ML-KEM: .key ОСТАВЛЕН на диске — \
                                                      секрет не найден в vault на диске",
                                                );
                                            }
                                        }
                                        this.settings.save();
                                        cx.notify();
                                    }
                                    Err(e) => {
                                        crate::startup::log(&format!(
                                            "ML-KEM: сохранение ключа: {e}"
                                        ));
                                    }
                                });
                                saved2.map(|()| format!("Ключ ML-KEM создан: {}", file.display()))'''

new = '''app_entity.update(app, |this, cx| match saved {
                                    Ok(()) => {
                                        this.kem_key = Some(sk.clone());
                                        this.kem_key_from =
                                            Some(file.to_string_lossy().to_string());
                                        this.settings.kem_keyfile =
                                            Some(file.to_string_lossy().to_string());
                                        // Раунд 58 (49): ключ попадает в контейнер + vault
                                        let vault_result =
                                            this.add_key_to_container(&file.to_string_lossy());
                                        let file_display = file.display().to_string();
                                        this.settings.save();
                                        cx.notify();
                                        // Формируем уведомление
                                        Some(match vault_result {
                                            Ok(()) => {
                                                crate::startup::log(
                                                    "ML-KEM: ключ добавлен в vault и сохранён на диск",
                                                );
                                                format!(
                                                    "Ключ ML-KEM создан: {}\nСохранён в защищённом хранилище. Plaintext-файл оставлен как резервная копия.",
                                                    file_display
                                                )
                                            }
                                            Err(e) => {
                                                crate::startup::log(&format!(
                                                    "ML-KEM: vault недоступен ({e}) — ключ только в plaintext-файле",
                                                ));
                                                format!(
                                                    "Ключ ML-KEM создан: {}\nХранилище заблокировано — ключ доступен только в этом сеансе. Разблокируйте хранилище, чтобы сохранить ключ навсегда.",
                                                    file_display
                                                )
                                            }
                                        })
                                    }
                                    Err(e) => {
                                        crate::startup::log(&format!(
                                            "ML-KEM: сохранение ключа: {e}"
                                        ));
                                        None
                                    }
                                })'''

if old in content:
    content = content.replace(old, new)
    with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'w', encoding='utf-8') as f:
        f.write(content)
    print("Replaced successfully")
else:
    print("Pattern not found")
    # Find the location
    idx = content.find('plaintext .key удалён')
    if idx >= 0:
        print(f"Found at index: {idx}")
        print(repr(content[idx:idx+200]))