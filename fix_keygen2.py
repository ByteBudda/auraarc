with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'r', encoding='utf-8') as f:
    content = f.read()

# Find the block by searching for unique markers
start_marker = 'saved2 = saved.clone()'
end_marker = 'saved2.map(|()| format!("'

start_idx = content.find(start_marker)
if start_idx == -1:
    print("Start marker not found")
    exit(1)

end_idx = content.find(end_marker, start_idx)
if end_idx == -1:
    print("End marker not found")
    exit(1)

# Include the end marker line
end_idx = content.find('\n', end_idx) + 1

print(f"Found block from {start_idx} to {end_idx}")
print("=== OLD BLOCK ===")
print(repr(content[start_idx:end_idx]))

new_block = '''app_entity.update(app, |this, cx| match saved {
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

content = content[:start_idx] + new_block + content[end_idx:]

with open(r'C:\Users\ByteBudda\Desktop\AuraArc\crates\auraarc-app\src\state.rs', 'w', encoding='utf-8') as f:
    f.write(content)

print("Replaced successfully")